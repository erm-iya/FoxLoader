using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Linq;
using System.Threading.Tasks;
using Windows.Storage.Pickers;
using ErmiyaDesktop.Localization;

namespace ErmiyaDesktop
{
    public sealed partial class MainPage : Page
    {
        [System.Runtime.InteropServices.DllImport("user32.dll")]
        private static extern bool MessageBeep(uint uType);
        private const uint MB_ICONASTERISK = 0x00000040;

        public ObservableCollection<DownloadItemViewModel> Downloads { get; } = new();
        public ObservableCollection<BatchLinkItemViewModel> BatchAllLinks { get; } = new();
        private readonly List<BatchLinkItemViewModel> _allDiscoveredBatchLinks = new();
        private readonly Dictionary<ulong, DownloadItemViewModel> _downloadsById = new();
        private readonly Queue<Func<Task>> _dialogQueue = new();
        private readonly HttpClient _pollClient = new() { Timeout = TimeSpan.FromSeconds(5) };
        private readonly Stopwatch _pollStopwatch = Stopwatch.StartNew();
        private double _lastPollSeconds = 0;
        private DispatcherTimer? _pollTimer;
        private bool _isPollRunning = false;
        private bool _isDialogShowing = false;
        private string _currentFilter = "all";
        private List<DownloadItemViewModel> _allDownloads = new();
        private List<DownloadItemViewModel> _itemsToDelete = new();
        private string _currentSortCol = "FileName";
        private bool _currentSortAscending = true;
        private AppSettingsModel _currentSettings = new();
        private ObservableCollection<QueueOrderItemViewModel> _editingQueueItems = new();
        private string _activeContextQueueId = "main";
        private List<string>? _pendingWildcardUrls = null;

        public MainPage()
        {
            try
            {
                this.InitializeComponent();
                LoadQueuesAndSettings();
                DownloadsList.ItemsSource = Downloads;
                BatchAllLinksListView.ItemsSource = BatchAllLinks;
                NavView.SelectedItem = NavView.MenuItems[0];

                LanguageManager.Instance.LanguageChanged += (s, e) => ApplyLanguage();
                SettingsView.Saved += (s, e) =>
                {
                    LoadQueuesAndSettings();
                    ApplyUiSettings();
                };
                ApplyLanguage();
                ApplyUiSettings();
                UpdateSortGlyphs();

                _pollTimer = new DispatcherTimer();
                _pollTimer.Interval = TimeSpan.FromSeconds(1);
                _pollTimer.Tick += PollTimer_Tick;
                _pollTimer.Start();
            }
            catch (Exception ex)
            {
                try
                {
                    System.IO.Directory.CreateDirectory(SettingsStorage.ProfileDirectory);
                    System.IO.File.WriteAllText(
                        System.IO.Path.Combine(SettingsStorage.ProfileDirectory, "crash.log"),
                        "MainPage ctor: " + ex.ToString());
                }
                catch { }
            }
        }

        private void ApplyUiSettings()
        {
            if (TopCommandBar != null)
            {
                bool showLabels = _currentSettings?.Ui?.ShowIconLabels ?? true;
                TopCommandBar.DefaultLabelPosition = showLabels
                    ? CommandBarDefaultLabelPosition.Right
                    : CommandBarDefaultLabelPosition.Collapsed;
            }
        }

        private async Task EnqueueDialogAsync(Func<Task> showAction)
        {
            _dialogQueue.Enqueue(showAction);
            await DrainDialogQueueAsync();
        }

        private async Task DrainDialogQueueAsync()
        {
            if (_isDialogShowing) return;
            while (_dialogQueue.Count > 0)
            {
                var next = _dialogQueue.Dequeue();
                _isDialogShowing = true;
                try
                {
                    await next();
                }
                catch (Exception ex)
                {
                    Debug.WriteLine($"Dialog queue error: {ex}");
                }
                finally
                {
                    _isDialogShowing = false;
                }
            }
        }

        private void EnqueueBatchLinksDialog(BatchInteractiveIncoming batchReq)
        {
            _ = EnqueueDialogAsync(async () =>
            {
                _allDiscoveredBatchLinks.Clear();
                foreach (var l in batchReq.Links)
                {
                    string ext = System.IO.Path.GetExtension(l.FileName).ToLowerInvariant();
                    bool isHtml = ext == ".html" || ext == ".htm" || ext == ".php" || ext == ".asp" || ext == ".aspx" || string.IsNullOrEmpty(ext);
                    bool isImg = ext == ".jpg" || ext == ".jpeg" || ext == ".png" || ext == ".gif" || ext == ".webp";
                    _allDiscoveredBatchLinks.Add(new BatchLinkItemViewModel
                    {
                        IsSelected = !isHtml,
                        FileName = l.FileName,
                        FileType = !string.IsNullOrEmpty(l.FileType) ? l.FileType : "Generic",
                        Url = l.Url,
                        LinkText = l.LinkText,
                        IsHtml = isHtml,
                        IsImage = isImg
                    });
                }
                ApplyBatchLinksFilter();
                BatchAllLinksDialog.XamlRoot = this.XamlRoot;
                SaveToOneDirTextBox.Text = PathResolver.ResolveBaseDirectory(_currentSettings);
                UpdateBatchSaveControls();
                await BatchAllLinksDialog.ShowAsync();
            });
        }

        private void EnqueueWildcardFollowUp(List<string> generatedUrls)
        {
            _ = EnqueueDialogAsync(async () =>
            {
                BatchUrlsTextBox.Text = string.Join(Environment.NewLine, generatedUrls);
                BatchAddDialog.XamlRoot = this.XamlRoot;
                BatchSavePathBox.Text = PathResolver.ResolveBaseDirectory(_currentSettings);
                await BatchAddDialog.ShowAsync();
            });
        }

        private async void PollTimer_Tick(object? sender, object e)
        {
            if (_isPollRunning) return;
            _isPollRunning = true;

            try
            {
                // Fetch interactive requests and queue ContentDialogs through a single serializer (W03).
                if (!_isDialogShowing)
                {
                    try
                    {
                        var irResponse = await _pollClient.GetAsync(FoxLoaderConfig.BaseUrl + "/pop_interactive");
                        if (irResponse.IsSuccessStatusCode)
                        {
                            var irJson = await irResponse.Content.ReadAsStringAsync();
                            if (irJson != "null")
                            {
                                var req = JsonSerializer.Deserialize<InteractiveReq>(irJson, new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
                                if (req != null && !string.IsNullOrEmpty(req.Url))
                                {
                                    var win = new AddDownloadWindow(req.Url, req.FileName);
                                    win.Activate();
                                }
                            }
                        }

                        var birResponse = await _pollClient.GetAsync(FoxLoaderConfig.BaseUrl + "/pop_batch_interactive");
                        if (birResponse.IsSuccessStatusCode)
                        {
                            var birJson = await birResponse.Content.ReadAsStringAsync();
                            if (birJson != "null")
                            {
                                var batchReq = JsonSerializer.Deserialize<BatchInteractiveIncoming>(birJson, new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
                                if (batchReq != null && batchReq.Links?.Count > 0)
                                {
                                    EnqueueBatchLinksDialog(batchReq);
                                }
                            }
                        }
                    }
                    catch { }
                }

                // Reconcile full downloads list by ID using actual elapsed poll interval (W04, W09, W10, W16).
                double nowSec = _pollStopwatch.Elapsed.TotalSeconds;
                double elapsedSec = _lastPollSeconds > 0 ? Math.Max(0.25, nowSec - _lastPollSeconds) : 1.0;
                _lastPollSeconds = nowSec;

                var response = await _pollClient.GetAsync(FoxLoaderConfig.BaseUrl + "/status");
                if (response.IsSuccessStatusCode)
                {
                    var json = await response.Content.ReadAsStringAsync();
                    var statuses = JsonSerializer.Deserialize<JobStatus[]>(json, new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
                    if (statuses == null) return;

                    var activeIds = new HashSet<ulong>();
                    string speedUnit = _currentSettings?.Ui?.SpeedUnit ?? "Bytes";
                    bool playSound = _currentSettings?.Ui?.NotificationSounds ?? true;
                    bool anyNewlyCompleted = false;

                    foreach (var status in statuses)
                    {
                        activeIds.Add(status.Id);
                        if (!_downloadsById.TryGetValue(status.Id, out var vm))
                        {
                            vm = new DownloadItemViewModel
                            {
                                Id = status.Id,
                                FileName = status.FileName,
                                Url = status.Url,
                                SavePath = status.SavePath,
                                Queue = status.Queue,
                                LastTryAt = DateTimeOffset.Now
                            };
                            _downloadsById[status.Id] = vm;
                            _allDownloads.Add(vm);
                        }
                        else
                        {
                            if (!string.Equals(vm.FileName, status.FileName, StringComparison.Ordinal))
                                vm.FileName = status.FileName;
                            if (!string.Equals(vm.SavePath, status.SavePath, StringComparison.Ordinal))
                                vm.SavePath = status.SavePath;
                            if (!string.Equals(vm.Url, status.Url, StringComparison.Ordinal))
                                vm.Url = status.Url;
                            if (!string.Equals(vm.Queue, status.Queue, StringComparison.Ordinal))
                                vm.Queue = status.Queue;
                        }

                        string prevStatus = vm.Status;
                        bool wasCompleted = PathResolver.IsCompletedStatus(prevStatus);

                        long currentDownloaded = (long)status.Downloaded;
                        long downloadedDelta = Math.Max(0, currentDownloaded - vm.LastDownloadedBytes);
                        vm.LastDownloadedBytes = currentDownloaded;
                        vm.DownloadedBytes = status.Downloaded;
                        vm.TotalSize = status.TotalSize;

                        bool isPaused = PathResolver.IsPausedStatus(status.StatusText);
                        bool isCompleted = PathResolver.IsCompletedStatus(status.StatusText);
                        bool isFailed = PathResolver.IsFailedStatus(status.StatusText);

                        if (!string.Equals(prevStatus, status.StatusText, StringComparison.Ordinal))
                        {
                            vm.LastTryAt = DateTimeOffset.Now;
                        }
                        if (isCompleted && !wasCompleted)
                        {
                            anyNewlyCompleted = true;
                        }

                        if (isPaused)
                        {
                            vm.SmoothedSpeed = 0;
                            vm.SpeedText = PathResolver.FormatSpeed(0, speedUnit);
                            vm.RemainingSeconds = long.MaxValue - 2;
                            vm.RemainingText = LanguageManager.Instance.Get("Status_Paused", "Paused");
                        }
                        else if (isCompleted)
                        {
                            vm.SmoothedSpeed = 0;
                            vm.SpeedText = PathResolver.FormatSpeed(0, speedUnit);
                            vm.RemainingSeconds = 0;
                            vm.RemainingText = LanguageManager.Instance.Get("Status_Completed", "Completed");
                        }
                        else if (isFailed)
                        {
                            vm.SmoothedSpeed = 0;
                            vm.SpeedText = PathResolver.FormatSpeed(0, speedUnit);
                            vm.RemainingSeconds = long.MaxValue - 1;
                            vm.RemainingText = LanguageManager.Instance.Get("Status_Failed", "Failed");
                        }
                        else
                        {
                            double instantRate = downloadedDelta / elapsedSec;
                            const double alpha = 0.35;
                            vm.SmoothedSpeed = alpha * instantRate + (1.0 - alpha) * vm.SmoothedSpeed;
                            vm.SpeedText = PathResolver.FormatSpeed(vm.SmoothedSpeed, speedUnit);

                            if (status.TotalSize.HasValue && status.TotalSize.Value > 0 && vm.SmoothedSpeed > 128)
                            {
                                long bytesRemaining = Math.Max(0, (long)status.TotalSize.Value - currentDownloaded);
                                long secondsLeft = (long)(bytesRemaining / vm.SmoothedSpeed);
                                vm.RemainingSeconds = secondsLeft;
                                vm.RemainingText = PathResolver.FormatRemainingTime(secondsLeft);
                            }
                            else
                            {
                                vm.RemainingSeconds = long.MaxValue;
                                vm.RemainingText = "Estimating...";
                            }
                        }

                        if (status.Chunks != null && status.Chunks.Length > 1)
                        {
                            vm.ResumeCapabilityText = "Yes (Multi-part)";
                        }
                        else if (status.Chunks != null && status.Chunks.Length == 1 && status.TotalSize.HasValue)
                        {
                            vm.ResumeCapabilityText = "Single stream";
                        }
                        else
                        {
                            vm.ResumeCapabilityText = LanguageManager.Instance.Get("Status_Unknown", "Unknown");
                        }

                        if (status.TotalSize.HasValue && status.TotalSize.Value > 0)
                        {
                            vm.Progress = ((double)status.Downloaded / status.TotalSize.Value) * 100.0;
                            vm.PercentageText = $"{vm.Progress:F1}%";
                            vm.TotalSizeText = PathResolver.FormatBytes(status.TotalSize.Value);

                            if (status.Chunks != null)
                            {
                                if (vm.Chunks.Count != status.Chunks.Length)
                                {
                                    vm.Chunks.Clear();
                                    foreach (var _ in status.Chunks) vm.Chunks.Add(new ChunkViewModel());
                                }
                                for (int i = 0; i < status.Chunks.Length; i++)
                                {
                                    var c = status.Chunks[i];
                                    double ratio = 0;
                                    if (c.End > c.Start) ratio = (double)c.Downloaded / (c.End - c.Start + 1);
                                    vm.Chunks[i].ProgressWidth = Math.Max(0, Math.Min(1, ratio));
                                }
                            }
                        }
                        else
                        {
                            vm.Progress = 0;
                            vm.PercentageText = isCompleted ? "100%" : LanguageManager.Instance.Get("Status_Unknown", "Unknown");
                            vm.TotalSizeText = status.Downloaded > 0
                                ? PathResolver.FormatBytes(status.Downloaded)
                                : LanguageManager.Instance.Get("Status_Unknown", "Unknown");
                        }

                        vm.Status = status.StatusText;
                    }

                    // Drop confirmed items absent from authoritative /status response (W04).
                    for (int i = _allDownloads.Count - 1; i >= 0; i--)
                    {
                        var existing = _allDownloads[i];
                        if (existing.Id != 0 && !activeIds.Contains(existing.Id))
                        {
                            _downloadsById.Remove(existing.Id);
                            _allDownloads.RemoveAt(i);
                        }
                    }

                    if (anyNewlyCompleted && playSound)
                    {
                        try { MessageBeep(MB_ICONASTERISK); } catch { }
                    }

                    ApplyFilter();
                }
            }
            catch { }
            finally
            {
                _isPollRunning = false;
            }
        }

        public async void AddDownloadBtn_Click(object sender, RoutedEventArgs e)
        {
            await EnqueueDialogAsync(async () =>
            {
                NewDownloadDialog.XamlRoot = this.XamlRoot;
                SavePathTextBox.Text = PathResolver.ResolveBaseDirectory(_currentSettings);
                FileNameTextBox.Text = string.Empty;
                if (NewDownloadErrorText != null)
                {
                    NewDownloadErrorText.Text = string.Empty;
                    NewDownloadErrorText.Visibility = Visibility.Collapsed;
                }

                try
                {
                    var dataPackageView = Windows.ApplicationModel.DataTransfer.Clipboard.GetContent();
                    if (dataPackageView.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.Text))
                    {
                        var text = await dataPackageView.GetTextAsync();
                        if (Uri.TryCreate(text, UriKind.Absolute, out var uri) && (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps))
                        {
                            UrlTextBox.Text = text;
                        }
                        else
                        {
                            UrlTextBox.Text = string.Empty;
                        }
                    }
                    else
                    {
                        UrlTextBox.Text = string.Empty;
                    }
                }
                catch { UrlTextBox.Text = string.Empty; }

                await NewDownloadDialog.ShowAsync();
            });
        }

        private async void BatchDownloadBtn_Click(object sender, RoutedEventArgs e)
        {
            await EnqueueDialogAsync(async () =>
            {
                BatchAddDialog.XamlRoot = this.XamlRoot;
                BatchSavePathBox.Text = PathResolver.ResolveBaseDirectory(_currentSettings);
                BatchUrlsTextBox.Text = string.Empty;
                await BatchAddDialog.ShowAsync();
            });
        }

        private async void BatchAddDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            await ProcessBatchUrls(startImmediately: true);
        }

        private async void BatchAddDialog_SecondaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            await ProcessBatchUrls(startImmediately: false);
        }

        private async void GrabLinksFromWebpage_Click(object sender, RoutedEventArgs e)
        {
            var pageUrl = BatchWebpageUrlBox.Text.Trim();
            if (string.IsNullOrWhiteSpace(pageUrl)) return;

            if (!pageUrl.StartsWith("http://", StringComparison.OrdinalIgnoreCase) && !pageUrl.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
            {
                pageUrl = "https://" + pageUrl;
                BatchWebpageUrlBox.Text = pageUrl;
            }

            try
            {
                using var client = new HttpClient();
                client.DefaultRequestHeaders.UserAgent.ParseAdd("Mozilla/5.0 (Windows NT 10.0; Win64; x64) FoxLoader/1.0");
                var html = await client.GetStringAsync(pageUrl);

                var baseUri = new Uri(pageUrl);
                var hrefRegex = new System.Text.RegularExpressions.Regex(@"href\s*=\s*[""'](?<url>[^""'#>]+)[""']", System.Text.RegularExpressions.RegexOptions.IgnoreCase);
                var matches = hrefRegex.Matches(html);

                bool hideHtml = HideHtmlCheckBox.IsChecked ?? true;
                var foundUrls = new HashSet<string>();

                foreach (System.Text.RegularExpressions.Match match in matches)
                {
                    var raw = match.Groups["url"].Value.Trim();
                    if (Uri.TryCreate(baseUri, raw, out var resolvedUri) && (resolvedUri.Scheme == Uri.UriSchemeHttp || resolvedUri.Scheme == Uri.UriSchemeHttps))
                    {
                        var path = resolvedUri.LocalPath.ToLowerInvariant();
                        if (hideHtml)
                        {
                            if (path.EndsWith(".html") || path.EndsWith(".htm") || path.EndsWith(".php") || path.EndsWith(".asp") || path.EndsWith(".aspx") || path.EndsWith(".jsp") || !path.Contains('.'))
                            {
                                continue;
                            }
                        }
                        foundUrls.Add(resolvedUri.AbsoluteUri);
                    }
                }

                BatchUrlsTextBox.Text = string.Join(Environment.NewLine, foundUrls);
            }
            catch (Exception ex)
            {
                BatchUrlsTextBox.Text = $"Error extracting links: {ex.Message}";
            }
        }

        private async System.Threading.Tasks.Task ProcessBatchUrls(bool startImmediately)
        {
            var text = BatchUrlsTextBox.Text;
            if (string.IsNullOrWhiteSpace(text)) return;
            var lines = text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
            var queue = BatchQueueComboBox.SelectedItem is ComboBoxItem cbi ? (cbi.Tag?.ToString() ?? cbi.Content?.ToString() ?? "main") : "main";

            bool routeByCategory = BatchRoutingRadio.SelectedIndex == 0;
            var customSavePath = BatchSavePathBox.Text?.Trim();
            bool hideHtml = HideHtmlCheckBox.IsChecked ?? false;

            var items = new List<object>();
            foreach (var line in lines)
            {
                var url = line.Trim();
                if (Uri.TryCreate(url, UriKind.Absolute, out var uri) && (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps))
                {
                    var ext = System.IO.Path.GetExtension(uri.LocalPath).ToLowerInvariant();
                    if (hideHtml && (ext == ".html" || ext == ".htm" || ext == ".php" || ext == ".asp" || ext == ".aspx" || ext == ".jsp"))
                    {
                        continue;
                    }

                    var fileName = System.IO.Path.GetFileName(uri.LocalPath);
                    if (string.IsNullOrEmpty(fileName)) fileName = "downloaded_file";
                    fileName = Uri.UnescapeDataString(fileName);

                    string targetPath = routeByCategory
                        ? PathResolver.ResolveCategoryFolder(_currentSettings, PathResolver.DetectCategory(fileName))
                        : PathResolver.ResolveDownloadDirectory(_currentSettings, customSavePath, null, fileName);

                    items.Add(new
                    {
                        url = url,
                        file_name = fileName,
                        save_path = targetPath,
                        start_immediately = startImmediately,
                        queue = queue
                    });
                }
            }

            if (items.Count > 0)
            {
                try
                {
                    var payload = new { items = items };
                    var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/batch_add", content);
                    if (!res.IsSuccessStatusCode)
                    {
                        ShowNotification($"Batch add failed (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                    }
                }
                catch (Exception ex)
                {
                    ShowNotification($"Batch add failed: {ex.Message}", InfoBarSeverity.Error);
                }
            }
        }

        public void ApplyLanguage()
        {
            var lm = LanguageManager.Instance;
            this.FlowDirection = lm.CurrentFlowDirection;

            if (ItemAllDownloads != null) ItemAllDownloads.Content = lm.Get("Nav_AllDownloads", "All Downloads");
            if (ItemUnfinished != null) ItemUnfinished.Content = lm.Get("Nav_Unfinished", "Unfinished");
            if (ItemCompleted != null) ItemCompleted.Content = lm.Get("Nav_Completed", "Completed");
            if (HeaderCategories != null) HeaderCategories.Content = lm.Get("Nav_Categories", "Categories");
            if (ItemCompressed != null) ItemCompressed.Content = lm.Get("Nav_Compressed", "Compressed");
            if (ItemDocuments != null) ItemDocuments.Content = lm.Get("Nav_Documents", "Documents");
            if (ItemMusic != null) ItemMusic.Content = lm.Get("Nav_Music", "Music");
            if (ItemPrograms != null) ItemPrograms.Content = lm.Get("Nav_Programs", "Programs");
            if (ItemVideo != null) ItemVideo.Content = lm.Get("Nav_Video", "Video");
            if (HeaderQueues != null) HeaderQueues.Content = lm.Get("Nav_Queues", "Queues");
            if (ItemMainQueue != null) ItemMainQueue.Content = lm.Get("Nav_MainQueue", "Main Queue");
            if (ItemNightQueue != null) ItemNightQueue.Content = lm.Get("Nav_NightQueue", "Night Queue");
            if (NavView?.SettingsItem is NavigationViewItem settingsNav)
            {
                settingsNav.Content = lm.Get("Nav_Settings", "Settings");
            }

            if (BtnAddUrl != null) BtnAddUrl.Label = lm.Get("Toolbar_AddUrl", "Add URL");
            if (BtnBatchUrls != null) BtnBatchUrls.Label = lm.Get("Toolbar_BatchUrls", "Batch URLs");
            if (BtnResume != null) BtnResume.Label = lm.Get("Toolbar_Resume", "Resume");
            if (BtnPause != null) BtnPause.Label = lm.Get("Toolbar_Pause", "Pause");
            if (BtnStopAll != null) BtnStopAll.Label = lm.Get("Toolbar_StopAll", "Stop All");
            if (BtnRemove != null) BtnRemove.Label = lm.Get("Toolbar_Remove", "Remove");
            if (BtnRemoveCompleted != null) BtnRemoveCompleted.Label = lm.Get("Toolbar_Clear", "Remove Completed");
            if (BtnExportImport != null) BtnExportImport.Label = lm.Get("Toolbar_ExportImport", "Export / Import");
            if (BtnScheduler != null) BtnScheduler.Label = lm.Get("Toolbar_Scheduler", "Scheduler");
            if (BtnOptions != null) BtnOptions.Label = lm.Get("Toolbar_Options", "Options");

            if (ColFileName != null) ColFileName.Text = lm.Get("Header_FileName", "File Name");
            if (ColSize != null) ColSize.Text = lm.Get("Header_Size", "Size");
            if (ColStatus != null) ColStatus.Text = lm.Get("Header_Status", "Status");
            if (ColTimeLeft != null) ColTimeLeft.Text = lm.Get("Header_TimeLeft", "Time Left");
            if (ColTransferRate != null) ColTransferRate.Text = lm.Get("Header_TransferRate", "Transfer Rate");
            if (ColLastTry != null) ColLastTry.Text = lm.Get("Header_LastTry", "Last Try");
        }

        private async void BrowseButton_Click(object sender, RoutedEventArgs e)
        {
            var folderPicker = new FolderPicker();
            var hwnd = System.Diagnostics.Process.GetCurrentProcess().MainWindowHandle;
            WinRT.Interop.InitializeWithWindow.Initialize(folderPicker, hwnd);

            folderPicker.SuggestedStartLocation = PickerLocationId.Downloads;
            folderPicker.FileTypeFilter.Add("*");

            var folder = await folderPicker.PickSingleFolderAsync();
            if (folder != null)
            {
                SavePathTextBox.Text = folder.Path;
            }
        }

        private void CategoryComboBox_SelectionChanged(object sender, SelectionChangedEventArgs e)
        {
            if (CategoryComboBox.SelectedItem is ComboBoxItem item && SavePathTextBox != null)
            {
                var cat = item.Content?.ToString() ?? "General";
                SavePathTextBox.Text = PathResolver.ResolveCategoryFolder(_currentSettings, cat);
            }
        }

        private void UrlTextBox_TextChanged(object sender, TextChangedEventArgs e)
        {
            try {
                if (Uri.TryCreate(UrlTextBox.Text, UriKind.Absolute, out var uri)) {
                    var fileName = System.IO.Path.GetFileName(uri.LocalPath);
                    if (!string.IsNullOrEmpty(fileName)) {
                        FileNameTextBox.Text = Uri.UnescapeDataString(fileName);
                        
                        var ext = System.IO.Path.GetExtension(fileName).ToLower();
                        if (ext == ".zip" || ext == ".rar" || ext == ".7z") CategoryComboBox.SelectedIndex = 1;
                        else if (ext == ".pdf" || ext == ".doc" || ext == ".txt") CategoryComboBox.SelectedIndex = 2;
                        else if (ext == ".mp3" || ext == ".wav") CategoryComboBox.SelectedIndex = 3;
                        else if (ext == ".exe" || ext == ".msi") CategoryComboBox.SelectedIndex = 4;
                        else if (ext == ".mp4" || ext == ".mkv") CategoryComboBox.SelectedIndex = 5;
                        else CategoryComboBox.SelectedIndex = 0;
                    }
                }
            } catch {}
        }

        private async void NewDownloadDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            var url = UrlTextBox.Text?.Trim() ?? string.Empty;
            var fileName = FileNameTextBox.Text?.Trim() ?? string.Empty;
            var category = (CategoryComboBox.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "General";
            var savePath = PathResolver.ResolveDownloadDirectory(_currentSettings, SavePathTextBox.Text, category, fileName);
            bool startImmediately = StartNowCheckBox.IsChecked ?? true;
            string queueName = QueueComboBox.SelectedItem is ComboBoxItem cbi ? (cbi.Tag?.ToString() ?? cbi.Content?.ToString() ?? "main") : "main";

            if (!Uri.TryCreate(url, UriKind.Absolute, out var parsed) ||
                (parsed.Scheme != Uri.UriSchemeHttp && parsed.Scheme != Uri.UriSchemeHttps))
            {
                args.Cancel = true;
                if (NewDownloadErrorText != null)
                {
                    NewDownloadErrorText.Text = LanguageManager.Instance.Get("Msg_InvalidUrl", "Please enter a valid http:// or https:// URL.");
                    NewDownloadErrorText.Visibility = Visibility.Visible;
                }
                return;
            }
            if (string.IsNullOrWhiteSpace(fileName))
            {
                args.Cancel = true;
                if (NewDownloadErrorText != null)
                {
                    NewDownloadErrorText.Text = LanguageManager.Instance.Get("Msg_EmptyFileName", "File name cannot be empty.");
                    NewDownloadErrorText.Visibility = Visibility.Visible;
                }
                return;
            }

            var deferral = args.GetDeferral();
            try
            {
                var payload = new { url = url, file_name = fileName, save_path = savePath, start_immediately = startImmediately, queue = queueName };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var response = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/add", content);

                if (response.IsSuccessStatusCode)
                {
                    var resJson = await response.Content.ReadAsStringAsync();
                    var addRes = JsonSerializer.Deserialize<AddDownloadRes>(resJson, new JsonSerializerOptions { PropertyNameCaseInsensitive = true });
                    ulong newId = addRes?.Id ?? 0;
                    var item = new DownloadItemViewModel
                    {
                        Id = newId,
                        FileName = fileName,
                        Url = url,
                        SavePath = savePath,
                        Queue = queueName,
                        Status = startImmediately ? "Starting..." : "Added to queue",
                        Progress = 0,
                        TotalSizeText = LanguageManager.Instance.Get("Status_Unknown", "Unknown"),
                        SpeedText = PathResolver.FormatSpeed(0, _currentSettings?.Ui?.SpeedUnit),
                        RemainingText = "Estimating...",
                        LastTryAt = DateTimeOffset.Now
                    };
                    if (newId != 0) _downloadsById[newId] = item;
                    _allDownloads.Add(item);
                    if (MatchesFilter(item)) Downloads.Add(item);
                    UrlTextBox.Text = string.Empty;
                    if (NewDownloadErrorText != null) NewDownloadErrorText.Visibility = Visibility.Collapsed;
                }
                else
                {
                    args.Cancel = true;
                    if (NewDownloadErrorText != null)
                    {
                        NewDownloadErrorText.Text = $"Core rejected request (HTTP {(int)response.StatusCode}).";
                        NewDownloadErrorText.Visibility = Visibility.Visible;
                    }
                }
            }
            catch (Exception ex)
            {
                args.Cancel = true;
                if (NewDownloadErrorText != null)
                {
                    NewDownloadErrorText.Text = $"Core is offline: {ex.Message}";
                    NewDownloadErrorText.Visibility = Visibility.Visible;
                }
            }
            finally
            {
                deferral.Complete();
            }
        }

        private void Grid_DoubleTapped(object sender, Microsoft.UI.Xaml.Input.DoubleTappedRoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item)
            {
                try
                {
                    var progressWin = new DownloadProgressWindow(item);
                    progressWin.Activate();
                }
                catch (Exception ex)
                {
                    System.Diagnostics.Debug.WriteLine($"Error launching DownloadProgressWindow: {ex}");
                }
            }
        }

        private async void CalculateMD5_Click(object sender, RoutedEventArgs e)
        {
            await CalculateChecksum("md5");
        }

        private async void CalculateSHA256_Click(object sender, RoutedEventArgs e)
        {
            await CalculateChecksum("sha256");
        }

        private async System.Threading.Tasks.Task CalculateChecksum(string algo)
        {
            ChecksumTextBox.Text = "Calculating hash...";
            try
            {
                var filePath = System.IO.Path.Combine(PropPathText.Text, PropFileNameText.Text);
                using var client = new HttpClient();
                var payload = new { file_path = filePath, algorithm = algo };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await client.PostAsync(FoxLoaderConfig.BaseUrl + "/verify_checksum", content);
                if (res.IsSuccessStatusCode)
                {
                    var resJson = await res.Content.ReadAsStringAsync();
                    using var doc = JsonDocument.Parse(resJson);
                    if (doc.RootElement.TryGetProperty("hash", out var h))
                    {
                        ChecksumTextBox.Text = h.GetString();
                    }
                }
                else
                {
                    ChecksumTextBox.Text = "Hash calculation failed (File may be downloading)";
                }
            }
            catch (Exception ex)
            {
                ChecksumTextBox.Text = ex.Message;
            }
        }

        private void MenuOpen_Click(object sender, RoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item) {
                var filePath = System.IO.Path.Combine(item.SavePath, item.FileName);
                if (System.IO.File.Exists(filePath)) {
                    System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo {
                        FileName = filePath,
                        UseShellExecute = true
                    });
                }
            }
        }

        private void MenuOpenFolder_Click(object sender, RoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item) {
                var filePath = System.IO.Path.Combine(item.SavePath, item.FileName);
                if (System.IO.File.Exists(filePath)) {
                    System.Diagnostics.Process.Start("explorer.exe", $"/select,\"{filePath}\"");
                } else if (System.IO.Directory.Exists(item.SavePath)) {
                    System.Diagnostics.Process.Start("explorer.exe", $"\"{item.SavePath}\"");
                }
            }
        }

        private List<DownloadItemViewModel> GetSelectedDownloads(DownloadItemViewModel? contextItem = null)
        {
            var selected = DownloadsList.SelectedItems.OfType<DownloadItemViewModel>().ToList();
            if (contextItem != null && !selected.Contains(contextItem))
            {
                selected = new List<DownloadItemViewModel> { contextItem };
            }
            if (selected.Count == 0 && DownloadsList.SelectedItem is DownloadItemViewModel current)
            {
                selected.Add(current);
            }
            return selected;
        }

        private async void MenuPause_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            using var client = new HttpClient();
            foreach (var item in targets)
            {
                try
                {
                    var payload = new { id = item.Id };
                    var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    await client.PostAsync(FoxLoaderConfig.BaseUrl + "/pause", content);
                }
                catch { }
            }
        }

        private async void MenuResume_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            using var client = new HttpClient();
            foreach (var item in targets)
            {
                try
                {
                    var payload = new { id = item.Id };
                    var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    await client.PostAsync(FoxLoaderConfig.BaseUrl + "/resume", content);
                }
                catch { }
            }
        }

        private void MenuOpenWith_Click(object sender, RoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item) {
                var filePath = System.IO.Path.Combine(item.SavePath, item.FileName);
                if (System.IO.File.Exists(filePath)) {
                    try {
                        System.Diagnostics.Process.Start("rundll32.exe", $"shell32.dll,OpenAs_RunDLL \"{filePath}\"");
                    } catch { }
                }
            }
        }

        private async void MenuRedownload_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            using var client = new HttpClient();
            foreach (var item in targets)
            {
                try
                {
                    var pauseContent = new StringContent(JsonSerializer.Serialize(new { id = item.Id }), Encoding.UTF8, "application/json");
                    await client.PostAsync(FoxLoaderConfig.BaseUrl + "/pause", pauseContent);

                    var payload = new { url = item.Url, file_name = item.FileName, save_path = item.SavePath, start_immediately = true, queue = "main" };
                    var addContent = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    await client.PostAsync(FoxLoaderConfig.BaseUrl + "/add", addContent);
                }
                catch { }
            }
        }

        private async void MenuMoveQueue_Click(object sender, RoutedEventArgs e)
        {
            if (sender is MenuFlyoutItem mfi)
            {
                var contextItem = mfi.DataContext as DownloadItemViewModel;
                var targets = GetSelectedDownloads(contextItem);
                string queueId = mfi.Tag?.ToString() ?? "main";
                var q = _currentSettings.Queues.FirstOrDefault(x => string.Equals(x.Id, queueId, StringComparison.OrdinalIgnoreCase) || string.Equals(x.Name, queueId, StringComparison.OrdinalIgnoreCase));
                string targetId = q?.Id ?? queueId;
                string targetName = q?.Name ?? targetId;

                using var client = new HttpClient();
                foreach (var item in targets)
                {
                    try
                    {
                        var payload = new { item_id = item.Id, queue = targetId };
                        var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                        var response = await client.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_move", content);
                        if (response.IsSuccessStatusCode)
                        {
                            item.Queue = targetId;
                            item.Status = $"Moved to {targetName}";
                        }
                        else
                        {
                            ShowNotification($"Failed to move download (HTTP {(int)response.StatusCode})", InfoBarSeverity.Error);
                        }
                    }
                    catch (Exception ex)
                    {
                        ShowNotification($"Failed to move download: {ex.Message}", InfoBarSeverity.Error);
                    }
                }
                ApplyFilter();
            }
        }

        private void MenuCopyUrl_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            if (targets.Count > 0)
            {
                var text = string.Join(Environment.NewLine, targets.Select(t => t.Url));
                var dp = new Windows.ApplicationModel.DataTransfer.DataPackage();
                dp.SetText(text);
                Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(dp);
            }
        }

        private void MenuCopyFileName_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            if (targets.Count > 0)
            {
                var text = string.Join(Environment.NewLine, targets.Select(t => t.FileName));
                var dp = new Windows.ApplicationModel.DataTransfer.DataPackage();
                dp.SetText(text);
                Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(dp);
            }
        }

        private void MenuCopyPath_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            if (targets.Count > 0)
            {
                var text = string.Join(Environment.NewLine, targets.Select(t => System.IO.Path.Combine(t.SavePath, t.FileName)));
                var dp = new Windows.ApplicationModel.DataTransfer.DataPackage();
                dp.SetText(text);
                Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(dp);
            }
        }

        private void MenuVerifyChecksum_Click(object sender, RoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item) {
                ShowPropertiesFor(item);
            }
        }

        private void MenuProperties_Click(object sender, RoutedEventArgs e)
        {
            if ((sender as FrameworkElement)?.DataContext is DownloadItemViewModel item) {
                ShowPropertiesFor(item);
            }
        }

        private async void ShowPropertiesFor(DownloadItemViewModel item)
        {
            await EnqueueDialogAsync(async () =>
            {
                PropFileNameText.Text = item.FileName;
                PropStatusText.Text = item.Status;
                PropUrlText.Text = item.Url;
                PropSizeText.Text = item.TotalSizeText;
                PropSpeedText.Text = item.SpeedText;
                PropPathText.Text = item.SavePath;
                ChecksumTextBox.Text = string.Empty;

                PropertiesDialog.XamlRoot = this.XamlRoot;
                await PropertiesDialog.ShowAsync();
            });
        }

        private void MenuDeleteFromDisk_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            if (targets.Count > 0)
            {
                PromptDelete(targets, deleteFromDisk: true);
            }
        }

        private void MenuDelete_Click(object sender, RoutedEventArgs e)
        {
            var contextItem = (sender as FrameworkElement)?.DataContext as DownloadItemViewModel;
            var targets = GetSelectedDownloads(contextItem);
            if (targets.Count > 0)
            {
                PromptDelete(targets, deleteFromDisk: false);
            }
        }

        private void TopMenuPause_Click(object sender, RoutedEventArgs e)
        {
            MenuPause_Click(sender, e);
        }

        private void TopMenuResume_Click(object sender, RoutedEventArgs e)
        {
            MenuResume_Click(sender, e);
        }

        private void TopMenuDelete_Click(object sender, RoutedEventArgs e)
        {
            var targets = GetSelectedDownloads();
            if (targets.Count > 0)
            {
                PromptDelete(targets, deleteFromDisk: false);
            }
        }

        private async void PromptDelete(List<DownloadItemViewModel> items, bool deleteFromDisk = false)
        {
            await EnqueueDialogAsync(async () =>
            {
                _itemsToDelete = new List<DownloadItemViewModel>(items);
                DeleteFileNameText.Text = items.Count == 1 ? items[0].FileName : $"{items.Count} items selected";
                DeleteFromDiskCheckBox.IsChecked = deleteFromDisk;
                DeleteConfirmDialog.XamlRoot = this.XamlRoot;
                await DeleteConfirmDialog.ShowAsync();
            });
        }

        private async void DeleteConfirmDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            bool deleteFromDisk = DeleteFromDiskCheckBox.IsChecked ?? false;
            var toDelete = _itemsToDelete.ToList();
            _itemsToDelete.Clear();
            int failures = 0;

            foreach (var item in toDelete)
            {
                try
                {
                    var payload = new { id = item.Id, delete_from_disk = deleteFromDisk };
                    var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/delete", content);
                    if (res.IsSuccessStatusCode)
                    {
                        _downloadsById.Remove(item.Id);
                        _allDownloads.Remove(item);
                        Downloads.Remove(item);
                    }
                    else
                    {
                        failures++;
                    }
                }
                catch
                {
                    failures++;
                }
            }

            if (failures > 0)
            {
                ShowNotification($"Failed to delete {failures} item(s). Core rejected the request or is offline.", InfoBarSeverity.Error);
            }
        }

        private void DownloadsList_KeyDown(object sender, Microsoft.UI.Xaml.Input.KeyRoutedEventArgs e)
        {
            if (e.Key == Windows.System.VirtualKey.Delete)
            {
                var targets = GetSelectedDownloads();
                if (targets.Count > 0)
                {
                    PromptDelete(targets, deleteFromDisk: false);
                    e.Handled = true;
                }
            }
            else if (e.Key == Windows.System.VirtualKey.Space)
            {
                var targets = GetSelectedDownloads();
                if (targets.Count > 0)
                {
                    bool anyActive = targets.Any(t => PathResolver.IsActiveTransferStatus(t.Status));
                    if (anyActive)
                    {
                        MenuPause_Click(sender, e);
                    }
                    else
                    {
                        MenuResume_Click(sender, e);
                    }
                    e.Handled = true;
                }
            }
        }

        private void ColHeader_PointerPressed(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
        {
            if (sender is FrameworkElement fe && fe.Tag is string col)
            {
                if (_currentSortCol == col)
                {
                    _currentSortAscending = !_currentSortAscending;
                }
                else
                {
                    _currentSortCol = col;
                    _currentSortAscending = true;
                }
                UpdateSortGlyphs();
                SortDownloadsList();
            }
        }

        private void UpdateSortGlyphs()
        {
            string glyph = _currentSortAscending ? " ▲" : " ▼";
            ColFileNameGlyph.Visibility = _currentSortCol == "FileName" ? Visibility.Visible : Visibility.Collapsed;
            ColFileNameGlyph.Text = glyph;
            ColSizeGlyph.Visibility = _currentSortCol == "Size" ? Visibility.Visible : Visibility.Collapsed;
            ColSizeGlyph.Text = glyph;
            ColStatusGlyph.Visibility = _currentSortCol == "Status" ? Visibility.Visible : Visibility.Collapsed;
            ColStatusGlyph.Text = glyph;
            ColTimeLeftGlyph.Visibility = _currentSortCol == "TimeLeft" ? Visibility.Visible : Visibility.Collapsed;
            ColTimeLeftGlyph.Text = glyph;
            ColTransferRateGlyph.Visibility = _currentSortCol == "TransferRate" ? Visibility.Visible : Visibility.Collapsed;
            ColTransferRateGlyph.Text = glyph;
            ColLastTryGlyph.Visibility = _currentSortCol == "LastTry" ? Visibility.Visible : Visibility.Collapsed;
            ColLastTryGlyph.Text = glyph;
        }

        private void SortDownloadsList()
        {
            IEnumerable<DownloadItemViewModel> query = _currentSortCol switch
            {
                "FileName" => _currentSortAscending ? _allDownloads.OrderBy(d => d.FileName, StringComparer.OrdinalIgnoreCase) : _allDownloads.OrderByDescending(d => d.FileName, StringComparer.OrdinalIgnoreCase),
                "Size" => _currentSortAscending ? _allDownloads.OrderBy(d => d.TotalSize ?? 0) : _allDownloads.OrderByDescending(d => d.TotalSize ?? 0),
                "Status" => _currentSortAscending ? _allDownloads.OrderBy(d => d.Status, StringComparer.OrdinalIgnoreCase) : _allDownloads.OrderByDescending(d => d.Status, StringComparer.OrdinalIgnoreCase),
                "TimeLeft" => _currentSortAscending ? _allDownloads.OrderBy(d => d.RemainingSeconds ?? long.MaxValue) : _allDownloads.OrderByDescending(d => d.RemainingSeconds ?? long.MaxValue),
                "TransferRate" => _currentSortAscending ? _allDownloads.OrderBy(d => d.SmoothedSpeed) : _allDownloads.OrderByDescending(d => d.SmoothedSpeed),
                "LastTry" => _currentSortAscending ? _allDownloads.OrderBy(d => d.LastTryAt ?? DateTimeOffset.MinValue) : _allDownloads.OrderByDescending(d => d.LastTryAt ?? DateTimeOffset.MinValue),
                _ => _allDownloads
            };
            _allDownloads = query.ToList();
            ApplyFilter();
        }

        private async void BatchWildcardBtn_Click(object sender, RoutedEventArgs e)
        {
            await EnqueueDialogAsync(async () =>
            {
                _pendingWildcardUrls = null;
                if (WildcardErrorText != null)
                {
                    WildcardErrorText.Text = string.Empty;
                    WildcardErrorText.Visibility = Visibility.Collapsed;
                }
                BatchWildcardDialog.XamlRoot = this.XamlRoot;
                UpdateWildcardPreviews();
                await BatchWildcardDialog.ShowAsync();

                if (_pendingWildcardUrls != null && _pendingWildcardUrls.Count > 0)
                {
                    var nextUrls = _pendingWildcardUrls;
                    _pendingWildcardUrls = null;
                    EnqueueWildcardFollowUp(nextUrls);
                }
            });
        }

        private void WildcardAddress_TextChanged(object sender, TextChangedEventArgs e)
        {
            UpdateWildcardPreviews();
        }

        private void WildcardParam_Changed(object sender, RoutedEventArgs e)
        {
            UpdateWildcardPreviews();
        }

        private void WildcardParam_Changed(NumberBox sender, NumberBoxValueChangedEventArgs args)
        {
            UpdateWildcardPreviews();
        }

        private void UpdateWildcardPreviews()
        {
            if (WildcardPreviewFirst == null || WildcardPreviewSecond == null || WildcardPreviewLast == null) return;
            string pattern = WildcardAddressBox?.Text?.Trim() ?? string.Empty;
            if (string.IsNullOrEmpty(pattern))
            {
                WildcardPreviewFirst.Text = string.Empty;
                WildcardPreviewSecond.Text = string.Empty;
                WildcardPreviewLast.Text = string.Empty;
                return;
            }

            bool isNumbers = WildcardNumbersRadio?.IsChecked ?? true;
            if (isNumbers)
            {
                long from = (long)(WildcardFromBox?.Value ?? 1);
                long to = (long)(WildcardToBox?.Value ?? 10);
                int digits = (int)(WildcardDigitsBox?.Value ?? 2);
                if (digits < 1) digits = 1;
                string fmt = new string('0', digits);

                WildcardPreviewFirst.Text = pattern.Contains('*') ? pattern.Replace("*", from.ToString(fmt)) : pattern;
                WildcardPreviewSecond.Text = pattern.Contains('*') ? pattern.Replace("*", (from + 1).ToString(fmt)) : pattern;
                WildcardPreviewLast.Text = pattern.Contains('*') ? pattern.Replace("*", to.ToString(fmt)) : pattern;
            }
            else
            {
                WildcardPreviewFirst.Text = pattern.Contains('*') ? pattern.Replace("*", "a") : pattern;
                WildcardPreviewSecond.Text = pattern.Contains('*') ? pattern.Replace("*", "b") : pattern;
                WildcardPreviewLast.Text = pattern.Contains('*') ? pattern.Replace("*", "z") : pattern;
            }
        }

        private void BatchWildcardDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            string pattern = WildcardAddressBox.Text.Trim();
            if (string.IsNullOrEmpty(pattern) || !pattern.Contains('*'))
            {
                args.Cancel = true;
                if (WildcardErrorText != null)
                {
                    WildcardErrorText.Text = "Please enter an address containing the '*' wildcard.";
                    WildcardErrorText.Visibility = Visibility.Visible;
                }
                return;
            }

            var generatedUrls = new List<string>();
            bool isNumbers = WildcardNumbersRadio.IsChecked ?? true;
            if (isNumbers)
            {
                if (double.IsNaN(WildcardFromBox.Value) || double.IsNaN(WildcardToBox.Value) || double.IsNaN(WildcardDigitsBox.Value))
                {
                    args.Cancel = true;
                    if (WildcardErrorText != null)
                    {
                        WildcardErrorText.Text = "From, To, and Wildcard size must be valid numbers.";
                        WildcardErrorText.Visibility = Visibility.Visible;
                    }
                    return;
                }

                long from = (long)WildcardFromBox.Value;
                long to = (long)WildcardToBox.Value;
                int digits = Math.Clamp((int)WildcardDigitsBox.Value, 1, 10);
                long start = Math.Min(from, to);
                long end = Math.Max(from, to);
                if (end - start > 9999)
                {
                    args.Cancel = true;
                    if (WildcardErrorText != null)
                    {
                        WildcardErrorText.Text = "Range is limited to 10,000 items per batch.";
                        WildcardErrorText.Visibility = Visibility.Visible;
                    }
                    return;
                }

                string fmt = new string('0', digits);
                for (long i = start; i <= end; i++)
                {
                    generatedUrls.Add(pattern.Replace("*", i.ToString(fmt)));
                }
            }
            else
            {
                for (char c = 'a'; c <= 'z'; c++)
                {
                    generatedUrls.Add(pattern.Replace("*", c.ToString()));
                }
            }

            // Defer opening BatchAddDialog until BatchWildcardDialog closes cleanly (W02).
            _pendingWildcardUrls = generatedUrls;
        }

        private async void ExportList_Click(object sender, RoutedEventArgs e)
        {
            await EnqueueDialogAsync(async () =>
            {
                ExportListDialog.XamlRoot = this.XamlRoot;
                await ExportListDialog.ShowAsync();
            });
        }

        private async void ExportListDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            List<DownloadItemViewModel> toExport = new();
            int option = ExportOptionsRadio.SelectedIndex;
            if (option == 0)
            {
                toExport = Downloads.Where(d => d.Status != "Completed").ToList();
            }
            else if (option == 1)
            {
                toExport = GetSelectedDownloads();
            }
            else
            {
                toExport = _allDownloads.ToList();
            }

            if (toExport.Count == 0) return;

            var savePicker = new FileSavePicker();
            savePicker.SuggestedStartLocation = PickerLocationId.Downloads;
            savePicker.FileTypeChoices.Add("Text File (*.txt)", new List<string>() { ".txt" });
            savePicker.SuggestedFileName = "FoxLoader_exported_links.txt";

            var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(App.CurrentWindow);
            WinRT.Interop.InitializeWithWindow.Initialize(savePicker, hwnd);

            var file = await savePicker.PickSaveFileAsync();
            if (file != null)
            {
                var sb = new StringBuilder();
                foreach (var item in toExport)
                {
                    sb.AppendLine(item.Url);
                }
                await Windows.Storage.FileIO.WriteTextAsync(file, sb.ToString());
            }
        }

        private async void ImportList_Click(object sender, RoutedEventArgs e)
        {
            var openPicker = new FileOpenPicker();
            openPicker.SuggestedStartLocation = PickerLocationId.Downloads;
            openPicker.FileTypeFilter.Add(".txt");

            var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(App.CurrentWindow);
            WinRT.Interop.InitializeWithWindow.Initialize(openPicker, hwnd);

            var file = await openPicker.PickSingleFileAsync();
            if (file != null)
            {
                var text = await Windows.Storage.FileIO.ReadTextAsync(file);
                var lines = text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries)
                                .Select(l => l.Trim().Trim('<', '>'))
                                .Where(l => l.StartsWith("http://", StringComparison.OrdinalIgnoreCase) || l.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
                                .ToList();

                if (lines.Count > 0)
                {
                    EnqueueWildcardFollowUp(lines);
                }
            }
        }

        private async void GrabAllLinksBtn_Click(object sender, RoutedEventArgs e)
        {
            var dialog = new ContentDialog
            {
                Title = "Download all links from webpage",
                PrimaryButtonText = "Fetch Links",
                CloseButtonText = "Cancel",
                XamlRoot = this.XamlRoot
            };
            var box = new TextBox
            {
                PlaceholderText = "https://example.com/downloads.html",
                Header = "Webpage Address:"
            };
            dialog.Content = box;
            var result = await dialog.ShowAsync();
            if (result == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(box.Text))
            {
                string url = box.Text.Trim();
                if (!url.StartsWith("http://", StringComparison.OrdinalIgnoreCase) && !url.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
                {
                    url = "https://" + url;
                }
                await FetchAndShowAllLinksAsync(url);
            }
        }

        private async System.Threading.Tasks.Task FetchAndShowAllLinksAsync(string pageUrl)
        {
            try
            {
                using var client = new HttpClient();
                var html = await client.GetStringAsync(pageUrl);
                var baseUri = new Uri(pageUrl);
                var matches = System.Text.RegularExpressions.Regex.Matches(html, @"<a\s+(?:[^>]*?\s+)?href=[""']([^""'#]+)[""'][^>]*>(.*?)</a>", System.Text.RegularExpressions.RegexOptions.IgnoreCase | System.Text.RegularExpressions.RegexOptions.Singleline);
                
                _allDiscoveredBatchLinks.Clear();
                foreach (System.Text.RegularExpressions.Match m in matches)
                {
                    var href = m.Groups[1].Value.Trim();
                    var linkText = System.Text.RegularExpressions.Regex.Replace(m.Groups[2].Value, "<.*?>", string.Empty).Trim();
                    if (string.IsNullOrEmpty(href) || href.StartsWith("javascript:", StringComparison.OrdinalIgnoreCase) || href.StartsWith("mailto:", StringComparison.OrdinalIgnoreCase))
                        continue;

                    if (Uri.TryCreate(baseUri, href, out var absoluteUri))
                    {
                        var absStr = absoluteUri.ToString();
                        string fileName = System.IO.Path.GetFileName(absoluteUri.LocalPath);
                        if (string.IsNullOrWhiteSpace(fileName)) fileName = "index.html";

                        string ext = System.IO.Path.GetExtension(fileName).ToLowerInvariant();
                        bool isHtml = ext == ".html" || ext == ".htm" || ext == ".php" || ext == ".asp" || ext == ".aspx" || string.IsNullOrEmpty(ext);
                        bool isImg = ext == ".jpg" || ext == ".jpeg" || ext == ".png" || ext == ".gif" || ext == ".webp";

                        string fileType = "Document";
                        if (isImg) fileType = "Image";
                        else if (ext == ".zip" || ext == ".rar" || ext == ".7z") fileType = "Compressed";
                        else if (ext == ".mp4" || ext == ".mkv" || ext == ".avi") fileType = "Video";
                        else if (ext == ".mp3" || ext == ".flac") fileType = "Music";
                        else if (ext == ".exe" || ext == ".msi") fileType = "Program";
                        else if (isHtml) fileType = "HTML Page";

                        _allDiscoveredBatchLinks.Add(new BatchLinkItemViewModel
                        {
                            IsSelected = !isHtml,
                            FileName = fileName,
                            FileType = fileType,
                            Url = absStr,
                            LinkText = string.IsNullOrWhiteSpace(linkText) ? fileName : linkText,
                            IsHtml = isHtml,
                            IsImage = isImg
                        });
                    }
                }

                ApplyBatchLinksFilter();
                await EnqueueDialogAsync(async () =>
                {
                    BatchAllLinksDialog.XamlRoot = this.XamlRoot;
                    SaveToOneDirTextBox.Text = PathResolver.ResolveBaseDirectory(_currentSettings);
                    UpdateBatchSaveControls();
                    await BatchAllLinksDialog.ShowAsync();
                });
            }
            catch (Exception ex)
            {
                var errDlg = new ContentDialog
                {
                    Title = "Failed to fetch webpage",
                    Content = ex.Message,
                    CloseButtonText = "OK",
                    XamlRoot = this.XamlRoot
                };
                await errDlg.ShowAsync();
            }
        }

        private void ApplyBatchLinksFilter()
        {
            string query = BatchAllLinksSearchBox?.Text?.Trim() ?? string.Empty;
            bool hideHtml = BatchHideHtmlCheck?.IsChecked ?? true;
            bool hideImages = BatchHideImagesCheck?.IsChecked ?? false;
            bool hideRepeated = BatchHideRepeatedCheck?.IsChecked ?? true;

            BatchAllLinks.Clear();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            foreach (var item in _allDiscoveredBatchLinks)
            {
                if (hideHtml && item.IsHtml) continue;
                if (hideImages && item.IsImage) continue;
                if (hideRepeated && seen.Contains(item.Url)) continue;

                if (!string.IsNullOrEmpty(query))
                {
                    if (!item.FileName.Contains(query, StringComparison.OrdinalIgnoreCase) &&
                        !item.Url.Contains(query, StringComparison.OrdinalIgnoreCase) &&
                        !item.FileType.Contains(query, StringComparison.OrdinalIgnoreCase))
                    {
                        continue;
                    }
                }

                seen.Add(item.Url);
                BatchAllLinks.Add(item);
            }
        }

        private void BatchAllLinksSearch_TextChanged(object sender, TextChangedEventArgs e)
        {
            ApplyBatchLinksFilter();
        }

        private void BatchFilterOption_Changed(object sender, RoutedEventArgs e)
        {
            ApplyBatchLinksFilter();
        }

        private void BatchAllLinksCheckAll_Click(object sender, RoutedEventArgs e)
        {
            foreach (var item in BatchAllLinks)
            {
                item.IsSelected = true;
            }
        }

        private void BatchAllLinksUncheckAll_Click(object sender, RoutedEventArgs e)
        {
            foreach (var item in BatchAllLinks)
            {
                item.IsSelected = false;
            }
        }

        private async void BrowseSaveToOneDir_Click(object sender, RoutedEventArgs e)
        {
            var folderPicker = new FolderPicker();
            folderPicker.SuggestedStartLocation = PickerLocationId.Downloads;
            folderPicker.FileTypeFilter.Add("*");

            var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(App.CurrentWindow);
            WinRT.Interop.InitializeWithWindow.Initialize(folderPicker, hwnd);

            var folder = await folderPicker.PickSingleFolderAsync();
            if (folder != null)
            {
                SaveToOneDirTextBox.Text = folder.Path;
                SaveToOneDirRadio.IsChecked = true;
            }
        }

        private void UpdateBatchSaveControls()
        {
            if (SaveToCategoryComboBox != null) SaveToCategoryComboBox.IsEnabled = SaveToOneCategoryRadio?.IsChecked == true;
            if (SaveToOneDirTextBox != null) SaveToOneDirTextBox.IsEnabled = SaveToOneDirRadio?.IsChecked == true;
        }

        private void BatchSaveMode_Changed(object sender, RoutedEventArgs e)
        {
            UpdateBatchSaveControls();
        }

        private async void BatchAllLinksDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            var selected = BatchAllLinks.Where(l => l.IsSelected).ToList();
            if (selected.Count == 0) return;

            bool startImmediately = BatchStartImmediatelyCheck.IsChecked ?? false;
            int failures = 0;

            foreach (var item in selected)
            {
                string targetDir;
                if (SaveToOneDirRadio.IsChecked == true)
                {
                    targetDir = PathResolver.ResolveDownloadDirectory(_currentSettings, SaveToOneDirTextBox.Text, null, item.FileName);
                }
                else if (SaveToOneCategoryRadio.IsChecked == true)
                {
                    var cat = (SaveToCategoryComboBox.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "General";
                    targetDir = PathResolver.ResolveCategoryFolder(_currentSettings, cat);
                }
                else
                {
                    targetDir = PathResolver.ResolveCategoryFolder(_currentSettings, PathResolver.DetectCategory(item.FileName));
                }

                try
                {
                    var payload = new
                    {
                        url = item.Url,
                        file_name = item.FileName,
                        save_path = targetDir,
                        start_immediately = startImmediately,
                        queue = "main"
                    };
                    var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                    var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/add", content);
                    if (!res.IsSuccessStatusCode) failures++;
                }
                catch
                {
                    failures++;
                }
            }

            if (failures > 0)
            {
                ShowNotification($"Added {selected.Count - failures} link(s); {failures} failed.", InfoBarSeverity.Warning);
            }
        }

        private static string AutoDetectCategory(string fileName)
        {
            string ext = System.IO.Path.GetExtension(fileName).ToLowerInvariant();
            if (ext == ".zip" || ext == ".rar" || ext == ".7z" || ext == ".tar" || ext == ".gz") return "Compressed";
            if (ext == ".pdf" || ext == ".doc" || ext == ".docx" || ext == ".txt" || ext == ".xlsx") return "Documents";
            if (ext == ".mp3" || ext == ".wav" || ext == ".ogg" || ext == ".flac") return "Music";
            if (ext == ".exe" || ext == ".msi" || ext == ".apk" || ext == ".dmg") return "Programs";
            if (ext == ".mp4" || ext == ".mkv" || ext == ".avi" || ext == ".mov") return "Video";
            return "General";
        }

        private async void TopMenuStopAll_Click(object sender, RoutedEventArgs e)
        {
            using var client = new HttpClient();
            var content = new StringContent("{}", Encoding.UTF8, "application/json");
            await client.PostAsync(FoxLoaderConfig.BaseUrl + "/pause_all", content);
        }

        private async void TopMenuClear_Click(object sender, RoutedEventArgs e)
        {
            try
            {
                var content = new StringContent("{}", Encoding.UTF8, "application/json");
                var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/delete_completed", content);
                if (!res.IsSuccessStatusCode)
                {
                    ShowNotification($"Failed to remove completed items (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                    return;
                }

                for (int i = _allDownloads.Count - 1; i >= 0; i--)
                {
                    if (PathResolver.IsCompletedStatus(_allDownloads[i].Status))
                    {
                        _downloadsById.Remove(_allDownloads[i].Id);
                        _allDownloads.RemoveAt(i);
                    }
                }
                ApplyFilter();
            }
            catch (Exception ex)
            {
                ShowNotification($"Failed to remove completed items: {ex.Message}", InfoBarSeverity.Error);
            }
        }

        private object? _lastSelectFoxLoaderenuItem = null;

        public void OpenSettings(string section = "appearance")
        {
            if (NavView.SelectedItem != null && NavView.SelectedItem != NavView.SettingsItem)
            {
                _lastSelectFoxLoaderenuItem = NavView.SelectedItem;
            }

            DownloadsViewGrid.Visibility = Visibility.Collapsed;
            SettingsView.Visibility = Visibility.Visible;
            NavView.IsBackButtonVisible = NavigationViewBackButtonVisible.Visible;
            SettingsView.LoadSettings();
            SettingsView.NavigateToSection(section);
        }

        private void CloseSettings(bool restoreNavSelection = true)
        {
            SettingsView.Visibility = Visibility.Collapsed;
            DownloadsViewGrid.Visibility = Visibility.Visible;
            NavView.IsBackButtonVisible = NavigationViewBackButtonVisible.Collapsed;
            LoadQueuesAndSettings();

            if (restoreNavSelection)
            {
                if (_lastSelectFoxLoaderenuItem != null && _lastSelectFoxLoaderenuItem != NavView.SettingsItem)
                {
                    NavView.SelectedItem = _lastSelectFoxLoaderenuItem;
                }
                else if (NavView.MenuItems.Count > 0)
                {
                    NavView.SelectedItem = NavView.MenuItems[0];
                }
            }
        }

        private void NavView_BackRequested(NavigationView sender, NavigationViewBackRequestedEventArgs args)
        {
            if (SettingsView.Visibility == Visibility.Visible)
            {
                CloseSettings();
            }
        }

        private void SettingsView_CloseRequested(object? sender, EventArgs e)
        {
            CloseSettings();
        }

        private void TopMenuOptions_Click(object sender, RoutedEventArgs e)
        {
            OpenSettings("appearance");
        }

        private void TopMenuScheduler_Click(object sender, RoutedEventArgs e)
        {
            OpenSettings("queues");
        }

        private void NavView_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
        {
            if (args.IsSettingsSelected)
            {
                OpenSettings();
                return;
            }

            if (SettingsView.Visibility == Visibility.Visible)
            {
                CloseSettings(restoreNavSelection: false);
            }

            if (args.SelectedItemContainer != null)
            {
                _lastSelectFoxLoaderenuItem = args.SelectedItem;
                _currentFilter = args.SelectedItemContainer.Tag?.ToString() ?? "all";
                ApplyFilter();
            }
        }

        private void ApplyFilter()
        {
            var filtered = _allDownloads.Where(MatchesFilter).ToList();
            for (int i = Downloads.Count - 1; i >= 0; i--)
            {
                if (!filtered.Contains(Downloads[i]))
                {
                    Downloads.RemoveAt(i);
                }
            }
            for (int i = 0; i < filtered.Count; i++)
            {
                var targetItem = filtered[i];
                int existingIdx = Downloads.IndexOf(targetItem);
                if (existingIdx == -1)
                {
                    Downloads.Insert(i, targetItem);
                }
                else if (existingIdx != i)
                {
                    Downloads.Move(existingIdx, i);
                }
            }
        }

        private bool MatchesFilter(DownloadItemViewModel item) {
            if (_currentFilter == "all") return true;
            if (_currentFilter == "unfinished") return item.Status != "Completed";
            if (_currentFilter == "completed") return item.Status == "Completed";
            
            string ext = System.IO.Path.GetExtension(item.FileName)?.ToLower() ?? "";
            if (_currentFilter == "cat_zip") return ext == ".zip" || ext == ".rar" || ext == ".7z" || ext == ".tar" || ext == ".gz";
            if (_currentFilter == "cat_docs") return ext == ".pdf" || ext == ".doc" || ext == ".docx" || ext == ".txt" || ext == ".xlsx";
            if (_currentFilter == "cat_music") return ext == ".mp3" || ext == ".wav" || ext == ".ogg" || ext == ".flac";
            if (_currentFilter == "cat_progs") return ext == ".exe" || ext == ".msi" || ext == ".apk" || ext == ".dmg";
            if (_currentFilter == "cat_video") return ext == ".mp4" || ext == ".mkv" || ext == ".avi" || ext == ".mov";
            if (_currentFilter == "queue_main")
            {
                return MatchesQueue(item, "main");
            }
            if (_currentFilter == "queue_night")
            {
                return MatchesQueue(item, "night");
            }
            if (_currentFilter.StartsWith("queue_"))
            {
                string targetQ = _currentFilter.Substring(6);
                return MatchesQueue(item, targetQ);
            }
            
            return true;
        }

        private bool MatchesQueue(DownloadItemViewModel item, string targetQueueId)
        {
            var q = _currentSettings.Queues.FirstOrDefault(x => string.Equals(x.Id, targetQueueId, StringComparison.OrdinalIgnoreCase));
            string qName = q?.Name ?? targetQueueId;

            if (string.Equals(targetQueueId, "main", StringComparison.OrdinalIgnoreCase))
            {
                return string.Equals(item.Queue, "main", StringComparison.OrdinalIgnoreCase) ||
                       string.Equals(item.Queue, "main queue", StringComparison.OrdinalIgnoreCase) ||
                       string.Equals(item.Queue, qName, StringComparison.OrdinalIgnoreCase) ||
                       string.IsNullOrEmpty(item.Queue);
            }
            if (string.Equals(targetQueueId, "night", StringComparison.OrdinalIgnoreCase))
            {
                return string.Equals(item.Queue, "night", StringComparison.OrdinalIgnoreCase) ||
                       string.Equals(item.Queue, "night queue", StringComparison.OrdinalIgnoreCase) ||
                       string.Equals(item.Queue, qName, StringComparison.OrdinalIgnoreCase);
            }

            return string.Equals(item.Queue, targetQueueId, StringComparison.OrdinalIgnoreCase) ||
                   string.Equals(item.Queue, qName, StringComparison.OrdinalIgnoreCase);
        }

        private static string FormatRemainingTime(long totalSeconds)
        {
            if (totalSeconds <= 0) return "--";
            if (totalSeconds < 60) return $"{totalSeconds} sec";
            
            var ts = TimeSpan.FromSeconds(totalSeconds);
            if (ts.TotalHours < 1)
            {
                return $"{ts.Minutes} min {ts.Seconds} sec";
            }
            if (ts.TotalDays < 1)
            {
                return $"{ts.Hours} hr {ts.Minutes} min";
            }
            return $"{ts.Days} d {ts.Hours} hr";
        }

        #region Queue Management & Context Actions

        private void LoadQueuesAndSettings()
        {
            try
            {
                _currentSettings = SettingsStorage.LoadFromDisk();
                _currentSettings.Queues ??= new();
                if (_currentSettings.Queues.Count == 0)
                {
                    _currentSettings.Queues.Add(new QueueConfigModel { Id = "main", Name = "Main Queue", MaxConcurrent = 3, StopOnEmpty = true });
                    _currentSettings.Queues.Add(new QueueConfigModel { Id = "night", Name = "Night Queue", MaxConcurrent = 2, StopOnEmpty = true, SchedulerEnabled = true, StartTime = "02:00", StopTime = "07:00", PowerActionOnFinish = "Sleep" });
                }
                RefreshQueuesInSidebar();
                PopulateQueueComboBoxes();
            }
            catch { }
        }

        private void RefreshQueuesInSidebar()
        {
            try
            {
                if (NavView?.MenuItems == null) return;

                int headerIdx = -1;
                for (int i = 0; i < NavView.MenuItems.Count; i++)
                {
                    if (NavView.MenuItems[i] is NavigationViewItemHeader hdr && (hdr.Name == "HeaderQueues" || hdr == HeaderQueues))
                    {
                        headerIdx = i;
                        break;
                    }
                }

                if (headerIdx == -1) return;

                // Remove previous dynamic queue items after HeaderQueues
                while (NavView.MenuItems.Count > headerIdx + 1)
                {
                    NavView.MenuItems.RemoveAt(NavView.MenuItems.Count - 1);
                }

                // Add configured queues from settings
                foreach (var q in _currentSettings.Queues)
                {
                    var navItem = new NavigationViewItem
                    {
                        Content = q.Name,
                        Tag = $"queue_{q.Id}",
                        Icon = new FontIcon { Glyph = (q.Id == "night" ? "\uE708" : "\uE8FD") },
                        ContextFlyout = CreateQueueContextFlyout(q.Id)
                    };
                    NavView.MenuItems.Add(navItem);
                }
            }
            catch { }
        }

        private void PopulateQueueComboBoxes()
        {
            try
            {
                if (QueueComboBox != null)
                {
                    string prevSelected = (QueueComboBox.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "";
                    QueueComboBox.Items.Clear();
                    int selectIdx = 0;
                    for (int i = 0; i < _currentSettings.Queues.Count; i++)
                    {
                        var q = _currentSettings.Queues[i];
                        QueueComboBox.Items.Add(new ComboBoxItem { Content = q.Name, Tag = q.Id });
                        if (q.Name == prevSelected || q.Id == prevSelected) selectIdx = i;
                    }
                    if (QueueComboBox.Items.Count > 0) QueueComboBox.SelectedIndex = selectIdx;
                }
                if (BatchQueueComboBox != null)
                {
                    string prevSelected = (BatchQueueComboBox.SelectedItem as ComboBoxItem)?.Content?.ToString() ?? "";
                    BatchQueueComboBox.Items.Clear();
                    int selectIdx = 0;
                    for (int i = 0; i < _currentSettings.Queues.Count; i++)
                    {
                        var q = _currentSettings.Queues[i];
                        BatchQueueComboBox.Items.Add(new ComboBoxItem { Content = q.Name, Tag = q.Id });
                        if (q.Name == prevSelected || q.Id == prevSelected) selectIdx = i;
                    }
                    if (BatchQueueComboBox.Items.Count > 0) BatchQueueComboBox.SelectedIndex = selectIdx;
                }
            }
            catch { }
        }

        private void RowContextMenu_Opening(object? sender, object e)
        {
            if (sender is MenuFlyout flyout)
            {
                var moveSubItem = flyout.Items.OfType<MenuFlyoutSubItem>().FirstOrDefault(x => x.Text == "Move to Queue");
                if (moveSubItem != null)
                {
                    moveSubItem.Items.Clear();
                    foreach (var q in _currentSettings.Queues)
                    {
                        var item = new MenuFlyoutItem { Text = q.Name, Tag = q.Id };
                        item.Click += MenuMoveQueue_Click;
                        moveSubItem.Items.Add(item);
                    }
                }
            }
        }

        private MenuFlyout CreateQueueContextFlyout(string queueId)
        {
            var lm = LanguageManager.Instance;
            var flyout = new MenuFlyout();

            var startItem = new MenuFlyoutItem { Text = lm.Get("Queue_Start", "Start Queue"), Tag = queueId, Icon = new FontIcon { Glyph = "\uE768" } };
            startItem.Click += QueueMenuStart_Click;
            flyout.Items.Add(startItem);

            var stopItem = new MenuFlyoutItem { Text = lm.Get("Queue_Stop", "Stop Queue"), Tag = queueId, Icon = new FontIcon { Glyph = "\uE769" } };
            stopItem.Click += QueueMenuStop_Click;
            flyout.Items.Add(stopItem);

            flyout.Items.Add(new MenuFlyoutSeparator());

            var editItem = new MenuFlyoutItem { Text = lm.Get("Queue_Edit", "Edit Queue..."), Tag = queueId, Icon = new FontIcon { Glyph = "\uE70F" } };
            editItem.Click += QueueMenuEdit_Click;
            flyout.Items.Add(editItem);

            var emptyItem = new MenuFlyoutItem { Text = lm.Get("Queue_Empty", "Empty Queue"), Tag = queueId, Icon = new FontIcon { Glyph = "\uE74D" } };
            emptyItem.Click += QueueMenuEmpty_Click;
            flyout.Items.Add(emptyItem);

            var deleteItem = new MenuFlyoutItem { Text = lm.Get("Queue_Delete", "Delete Queue..."), Tag = queueId, Icon = new FontIcon { Glyph = "\uE74D" } };
            deleteItem.Click += QueueMenuDelete_Click;
            flyout.Items.Add(deleteItem);

            flyout.Items.Add(new MenuFlyoutSeparator());

            var createItem = new MenuFlyoutItem { Text = lm.Get("Queue_Create", "Create New Queue..."), Tag = queueId, Icon = new FontIcon { Glyph = "\uE710" } };
            createItem.Click += QueueMenuCreate_Click;
            flyout.Items.Add(createItem);

            return flyout;
        }

        private void ShowNotification(string message, InfoBarSeverity severity = InfoBarSeverity.Informational)
        {
            if (PageNotification != null)
            {
                PageNotification.Message = message;
                PageNotification.Severity = severity;
                PageNotification.IsOpen = true;
            }
        }

        private async Task<bool> SyncSettingsToCoreAsync()
        {
            try
            {
                var json = JsonSerializer.Serialize(_currentSettings);
                var content = new StringContent(json, Encoding.UTF8, "application/json");
                var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/settings", content);
                return res.IsSuccessStatusCode;
            }
            catch
            {
                return false;
            }
        }

        private async void QueueMenuStart_Click(object sender, RoutedEventArgs e)
        {
            string queueId = (sender as FrameworkElement)?.Tag?.ToString() ?? _activeContextQueueId;
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == queueId);
            string qName = q?.Name ?? queueId;

            try
            {
                using var client = new HttpClient();
                var payload = new { queue_id = queueId };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var response = await client.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_start", content);
                if (response.IsSuccessStatusCode)
                {
                    ShowNotification($"Queue '{qName}' started.", InfoBarSeverity.Success);
                }
                else
                {
                    ShowNotification($"Failed to start queue '{qName}' (HTTP {(int)response.StatusCode}).", InfoBarSeverity.Error);
                }
            }
            catch (Exception ex)
            {
                ShowNotification($"Failed to start queue '{qName}': {ex.Message}", InfoBarSeverity.Error);
            }
        }

        private async void QueueMenuStop_Click(object sender, RoutedEventArgs e)
        {
            string queueId = (sender as FrameworkElement)?.Tag?.ToString() ?? _activeContextQueueId;
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == queueId);
            string qName = q?.Name ?? queueId;

            try
            {
                using var client = new HttpClient();
                var payload = new { queue_id = queueId };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var response = await client.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_stop", content);
                if (response.IsSuccessStatusCode)
                {
                    ShowNotification($"Queue '{qName}' stopped.", InfoBarSeverity.Informational);
                }
                else
                {
                    ShowNotification($"Failed to stop queue '{qName}' (HTTP {(int)response.StatusCode}).", InfoBarSeverity.Error);
                }
            }
            catch (Exception ex)
            {
                ShowNotification($"Failed to stop queue '{qName}': {ex.Message}", InfoBarSeverity.Error);
            }
        }

        private async void QueueMenuEdit_Click(object sender, RoutedEventArgs e)
        {
            string queueId = (sender as FrameworkElement)?.Tag?.ToString() ?? _activeContextQueueId;
            _activeContextQueueId = queueId;
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == queueId);
            if (q == null) return;

            await EnqueueDialogAsync(async () =>
            {
                EditQueueDialog.XamlRoot = this.XamlRoot;
                EditQueueDialog.Title = $"Edit Queue: {q.Name}";
                EditQueueNameBox.Text = q.Name;
                EditQueueMaxConcurrentBox.Value = q.MaxConcurrent > 0 ? q.MaxConcurrent : 3;
                EditQueueAutoStopToggle.IsOn = q.StopOnEmpty;

                EditQueuePowerActionCombo.SelectedIndex = q.PowerActionOnFinish switch
                {
                    "Shutdown" => 1,
                    "Sleep" => 2,
                    "Hibernate" => 3,
                    _ => 0
                };

                bool hasStart = !string.IsNullOrEmpty(q.StartTime);
                EditQueueSchedStartToggle.IsOn = hasStart;
                EditQueueStartTimePicker.IsEnabled = hasStart;
                if (TimeSpan.TryParse(q.StartTime, out var st)) EditQueueStartTimePicker.Time = st;
                else EditQueueStartTimePicker.Time = new TimeSpan(2, 0, 0);

                bool hasStop = !string.IsNullOrEmpty(q.StopTime);
                EditQueueSchedStopToggle.IsOn = hasStop;
                EditQueueStopTimePicker.IsEnabled = hasStop;
                if (TimeSpan.TryParse(q.StopTime, out var sp)) EditQueueStopTimePicker.Time = sp;
                else EditQueueStopTimePicker.Time = new TimeSpan(7, 0, 0);

                var days = q.ActiveDays ?? new List<byte> { 1, 2, 3, 4, 5, 6, 7 };
                EditQueueDayMon.IsChecked = days.Contains(1);
                EditQueueDayTue.IsChecked = days.Contains(2);
                EditQueueDayWed.IsChecked = days.Contains(3);
                EditQueueDayThu.IsChecked = days.Contains(4);
                EditQueueDayFri.IsChecked = days.Contains(5);
                EditQueueDaySat.IsChecked = days.Contains(6);
                EditQueueDaySun.IsChecked = days.Contains(7);

                _editingQueueItems.Clear();
                var queueItems = _allDownloads.Where(d => MatchesQueue(d, q.Id)).ToList();
                for (int i = 0; i < queueItems.Count; i++)
                {
                    var item = queueItems[i];
                    _editingQueueItems.Add(new QueueOrderItemViewModel
                    {
                        OrderIndex = i + 1,
                        Id = item.Id,
                        FileName = item.FileName,
                        TotalSizeText = item.TotalSizeText,
                        Status = item.Status
                    });
                }
                EditQueueItemsListView.ItemsSource = _editingQueueItems;

                await EditQueueDialog.ShowAsync();
            });
        }

        private void EditQueueSchedStartToggle_Toggled(object sender, RoutedEventArgs e)
        {
            if (EditQueueStartTimePicker != null)
            {
                EditQueueStartTimePicker.IsEnabled = EditQueueSchedStartToggle.IsOn;
            }
        }

        private void EditQueueSchedStopToggle_Toggled(object sender, RoutedEventArgs e)
        {
            if (EditQueueStopTimePicker != null)
            {
                EditQueueStopTimePicker.IsEnabled = EditQueueSchedStopToggle.IsOn;
            }
        }

        private void EditQueueMoveUpBtn_Click(object sender, RoutedEventArgs e)
        {
            int idx = EditQueueItemsListView.SelectedIndex;
            if (idx > 0)
            {
                _editingQueueItems.Move(idx, idx - 1);
                RefreshOrderBadges();
                EditQueueItemsListView.SelectedIndex = idx - 1;
            }
        }

        private void EditQueueMoveDownBtn_Click(object sender, RoutedEventArgs e)
        {
            int idx = EditQueueItemsListView.SelectedIndex;
            if (idx >= 0 && idx < _editingQueueItems.Count - 1)
            {
                _editingQueueItems.Move(idx, idx + 1);
                RefreshOrderBadges();
                EditQueueItemsListView.SelectedIndex = idx + 1;
            }
        }

        private void EditQueueRemoveItemBtn_Click(object sender, RoutedEventArgs e)
        {
            int idx = EditQueueItemsListView.SelectedIndex;
            if (idx >= 0)
            {
                _editingQueueItems.RemoveAt(idx);
                RefreshOrderBadges();
            }
        }

        private void RefreshOrderBadges()
        {
            for (int i = 0; i < _editingQueueItems.Count; i++)
            {
                _editingQueueItems[i].OrderIndex = i + 1;
            }
        }

        private async void EditQueueDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == _activeContextQueueId);
            if (q == null) return;

            string oldName = q.Name;
            string newName = EditQueueNameBox.Text.Trim();
            if (!string.IsNullOrEmpty(newName)) q.Name = newName;

            q.MaxConcurrent = (uint)Math.Max(1, EditQueueMaxConcurrentBox.Value);
            q.StopOnEmpty = EditQueueAutoStopToggle.IsOn;
            q.PowerActionOnFinish = (EditQueuePowerActionCombo.SelectedItem is ComboBoxItem cbi && cbi.Content != null)
                ? cbi.Content.ToString()!
                : "None";

            q.StartTime = EditQueueSchedStartToggle.IsOn ? EditQueueStartTimePicker.Time.ToString(@"hh\:mm") : null;
            q.StopTime = EditQueueSchedStopToggle.IsOn ? EditQueueStopTimePicker.Time.ToString(@"hh\:mm") : null;
            q.SchedulerEnabled = EditQueueSchedStartToggle.IsOn || EditQueueSchedStopToggle.IsOn;

            var days = new List<byte>();
            if (EditQueueDayMon.IsChecked == true) days.Add(1);
            if (EditQueueDayTue.IsChecked == true) days.Add(2);
            if (EditQueueDayWed.IsChecked == true) days.Add(3);
            if (EditQueueDayThu.IsChecked == true) days.Add(4);
            if (EditQueueDayFri.IsChecked == true) days.Add(5);
            if (EditQueueDaySat.IsChecked == true) days.Add(6);
            if (EditQueueDaySun.IsChecked == true) days.Add(7);
            q.ActiveDays = days.Count > 0 ? days : new List<byte> { 1, 2, 3, 4, 5, 6, 7 };

            // Save settings to disk and verify core sync (W12).
            SettingsStorage.SaveToDisk(_currentSettings);
            bool syncOk = await SyncSettingsToCoreAsync();

            var orderedIds = _editingQueueItems.Select(x => x.Id).ToList();
            bool reorderOk = true;
            try
            {
                var reorderPayload = new { queue_id = q.Id, item_ids = orderedIds };
                var content = new StringContent(JsonSerializer.Serialize(reorderPayload), Encoding.UTF8, "application/json");
                var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_reorder", content);
                reorderOk = res.IsSuccessStatusCode;
            }
            catch
            {
                reorderOk = false;
            }

            var currentQItems = _allDownloads.Where(d => MatchesQueue(d, q.Id)).ToList();
            foreach (var item in currentQItems)
            {
                if (!orderedIds.Contains(item.Id))
                {
                    try
                    {
                        var mvPayload = new { item_id = item.Id, queue = "main" };
                        var mvContent = new StringContent(JsonSerializer.Serialize(mvPayload), Encoding.UTF8, "application/json");
                        var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_move", mvContent);
                        if (res.IsSuccessStatusCode) item.Queue = "main";
                        else syncOk = false;
                    }
                    catch { syncOk = false; }
                }
            }

            if (oldName != q.Name)
            {
                foreach (var item in _allDownloads)
                {
                    if (string.Equals(item.Queue, oldName, StringComparison.OrdinalIgnoreCase))
                    {
                        item.Queue = q.Name;
                    }
                }
            }

            RefreshQueuesInSidebar();
            PopulateQueueComboBoxes();
            ApplyFilter();
            if (syncOk && reorderOk)
            {
                ShowNotification($"Queue '{q.Name}' updated successfully.", InfoBarSeverity.Success);
            }
            else
            {
                ShowNotification($"Queue '{q.Name}' saved locally, but live sync with core failed.", InfoBarSeverity.Warning);
            }
        }

        private async void QueueMenuEmpty_Click(object sender, RoutedEventArgs e)
        {
            string queueId = (sender as FrameworkElement)?.Tag?.ToString() ?? _activeContextQueueId;
            _activeContextQueueId = queueId;
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == queueId);
            if (q == null) return;

            await EnqueueDialogAsync(async () =>
            {
                EmptyQueueDialog.XamlRoot = this.XamlRoot;
                EmptyQueuePromptText.Text = $"Are you sure you want to empty queue '{q.Name}'?";
                await EmptyQueueDialog.ShowAsync();
            });
        }

        private async void EmptyQueueDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == _activeContextQueueId);
            if (q == null) return;

            try
            {
                var payload = new { queue_id = q.Id };
                var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_empty", content);
                if (!res.IsSuccessStatusCode)
                {
                    ShowNotification($"Failed to empty queue '{q.Name}' (HTTP {(int)res.StatusCode}).", InfoBarSeverity.Error);
                    return;
                }
            }
            catch (Exception ex)
            {
                ShowNotification($"Failed to empty queue '{q.Name}': {ex.Message}", InfoBarSeverity.Error);
                return;
            }

            var matching = _allDownloads.Where(d => MatchesQueue(d, q.Id)).ToList();
            foreach (var item in matching)
            {
                item.Queue = "main";
            }

            ApplyFilter();
            ShowNotification($"Queue '{q.Name}' emptied.", InfoBarSeverity.Informational);
        }

        private async void QueueMenuDelete_Click(object sender, RoutedEventArgs e)
        {
            string queueId = (sender as FrameworkElement)?.Tag?.ToString() ?? _activeContextQueueId;
            _activeContextQueueId = queueId;

            if (queueId == "main")
            {
                ShowNotification("The default 'Main Queue' cannot be deleted. You can edit or empty it.", InfoBarSeverity.Warning);
                return;
            }

            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == queueId);
            if (q == null) return;

            await EnqueueDialogAsync(async () =>
            {
                DeleteQueueDialog.XamlRoot = this.XamlRoot;
                DeleteQueuePromptText.Text = $"Are you sure you want to delete queue '{q.Name}'?";

                DeleteQueueTargetCombo.Items.Clear();
                foreach (var other in _currentSettings.Queues)
                {
                    if (other.Id != queueId)
                    {
                        DeleteQueueTargetCombo.Items.Add(new ComboBoxItem { Content = other.Name, Tag = other.Id });
                    }
                }
                if (DeleteQueueTargetCombo.Items.Count > 0) DeleteQueueTargetCombo.SelectedIndex = 0;

                DeleteQueueKeepFilesRadio.IsChecked = true;
                DeleteQueueTransferRadio.IsChecked = false;
                DeleteQueueWithFilesRadio.IsChecked = false;
                DeleteQueueTargetCombo.IsEnabled = false;

                await DeleteQueueDialog.ShowAsync();
            });
        }

        private void DeleteQueueTransferRadio_Checked(object sender, RoutedEventArgs e)
        {
            if (DeleteQueueTargetCombo != null) DeleteQueueTargetCombo.IsEnabled = true;
        }

        private void DeleteQueueTransferRadio_Unchecked(object sender, RoutedEventArgs e)
        {
            if (DeleteQueueTargetCombo != null) DeleteQueueTargetCombo.IsEnabled = false;
        }

        private async void DeleteQueueDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            var q = _currentSettings.Queues.FirstOrDefault(x => x.Id == _activeContextQueueId);
            if (q == null) return;

            var queueItems = _allDownloads.Where(d => MatchesQueue(d, q.Id)).ToList();
            int failures = 0;

            if (DeleteQueueWithFilesRadio.IsChecked == true || DeleteQueueKeepFilesRadio.IsChecked == true)
            {
                bool deleteFromDisk = DeleteQueueWithFilesRadio.IsChecked == true;
                foreach (var item in queueItems)
                {
                    try
                    {
                        var payload = new { id = item.Id, delete_from_disk = deleteFromDisk };
                        var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                        var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/delete", content);
                        if (res.IsSuccessStatusCode)
                        {
                            _downloadsById.Remove(item.Id);
                            _allDownloads.Remove(item);
                            Downloads.Remove(item);
                        }
                        else
                        {
                            failures++;
                        }
                    }
                    catch
                    {
                        failures++;
                    }
                }
            }
            else if (DeleteQueueTransferRadio.IsChecked == true)
            {
                string targetQId = (DeleteQueueTargetCombo.SelectedItem as ComboBoxItem)?.Tag?.ToString() ?? "main";
                foreach (var item in queueItems)
                {
                    try
                    {
                        var payload = new { item_id = item.Id, queue = targetQId };
                        var content = new StringContent(JsonSerializer.Serialize(payload), Encoding.UTF8, "application/json");
                        var res = await _pollClient.PostAsync(FoxLoaderConfig.BaseUrl + "/queue_move", content);
                        if (res.IsSuccessStatusCode) item.Queue = targetQId;
                        else failures++;
                    }
                    catch
                    {
                        failures++;
                    }
                }
            }

            if (failures > 0)
            {
                ShowNotification($"Failed updating {failures} item(s) while deleting queue '{q.Name}'. Queue kept to prevent drift.", InfoBarSeverity.Error);
                return;
            }

            _currentSettings.Queues.Remove(q);
            SettingsStorage.SaveToDisk(_currentSettings);
            bool syncOk = await SyncSettingsToCoreAsync();

            if (_currentFilter == $"queue_{q.Id}")
            {
                _currentFilter = "all";
                if (NavView.MenuItems.Count > 0) NavView.SelectedItem = NavView.MenuItems[0];
            }

            RefreshQueuesInSidebar();
            PopulateQueueComboBoxes();
            ApplyFilter();
            ShowNotification(
                syncOk ? $"Queue '{q.Name}' deleted." : $"Queue '{q.Name}' deleted locally; live sync with core failed.",
                syncOk ? InfoBarSeverity.Informational : InfoBarSeverity.Warning);
        }

        private async void QueueMenuCreate_Click(object sender, RoutedEventArgs e)
        {
            await EnqueueDialogAsync(async () =>
            {
                CreateQueueDialog.XamlRoot = this.XamlRoot;
                NewQueueNameBox.Text = string.Empty;
                NewQueueMaxConcurrentBox.Value = 3;
                NewQueueAutoStopToggle.IsOn = true;
                NewQueuePowerActionCombo.SelectedIndex = 0;
                NewQueueSchedStartToggle.IsOn = false;
                NewQueueSchedStopToggle.IsOn = false;
                await CreateQueueDialog.ShowAsync();
            });
        }

        private async void CreateQueueDialog_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
        {
            string name = NewQueueNameBox.Text.Trim();
            if (string.IsNullOrWhiteSpace(name))
            {
                args.Cancel = true;
                return;
            }

            string rawId = System.Text.RegularExpressions.Regex.Replace(name.ToLower(), @"[^a-z0-9]", "_");
            if (string.IsNullOrEmpty(rawId) || _currentSettings.Queues.Any(x => x.Id == rawId))
            {
                rawId = $"{rawId}_{Guid.NewGuid().ToString("N")[..4]}";
            }

            var newQueue = new QueueConfigModel
            {
                Id = rawId,
                Name = name,
                MaxConcurrent = (uint)Math.Max(1, NewQueueMaxConcurrentBox.Value),
                StopOnEmpty = NewQueueAutoStopToggle.IsOn,
                PowerActionOnFinish = (NewQueuePowerActionCombo.SelectedItem is ComboBoxItem cbi && cbi.Content != null)
                    ? cbi.Content.ToString()!
                    : "None",
                StartTime = NewQueueSchedStartToggle.IsOn ? NewQueueStartTimePicker.Time.ToString(@"hh\:mm") : null,
                StopTime = NewQueueSchedStopToggle.IsOn ? NewQueueStopTimePicker.Time.ToString(@"hh\:mm") : null,
                SchedulerEnabled = NewQueueSchedStartToggle.IsOn || NewQueueSchedStopToggle.IsOn,
                ActiveDays = new List<byte> { 1, 2, 3, 4, 5, 6, 7 }
            };

            _currentSettings.Queues.Add(newQueue);
            SettingsStorage.SaveToDisk(_currentSettings);
            bool syncOk = await SyncSettingsToCoreAsync();

            RefreshQueuesInSidebar();
            PopulateQueueComboBoxes();

            var newNavItem = NavView.MenuItems.OfType<NavigationViewItem>().FirstOrDefault(x => x.Tag?.ToString() == $"queue_{newQueue.Id}");
            if (newNavItem != null)
            {
                NavView.SelectedItem = newNavItem;
                _currentFilter = $"queue_{newQueue.Id}";
                ApplyFilter();
            }

            ShowNotification(
                syncOk ? $"Queue '{name}' created successfully." : $"Queue '{name}' saved locally; live sync with core failed.",
                syncOk ? InfoBarSeverity.Success : InfoBarSeverity.Warning);
        }

        #endregion
    }

    public class AddDownloadRes {
        public ulong Id { get; set; }
    }

    public class InteractiveReq {
        [JsonPropertyName("url")]
        public string Url { get; set; } = string.Empty;
        
        [JsonPropertyName("file_name")]
        public string FileName { get; set; } = string.Empty;
    }

    [Microsoft.UI.Xaml.Data.Bindable]
    public class DownloadItemViewModel : System.ComponentModel.INotifyPropertyChanged
    {
        public event System.ComponentModel.PropertyChangedEventHandler? PropertyChanged;

        public ulong Id { get; set; }
        public long LastDownloadedBytes { get; set; }
        public double SmoothedSpeed { get; set; }

        private string _url = string.Empty;
        public string Url 
        { 
            get => _url; 
            set { _url = value; PropertyChanged?.Invoke(this, new(nameof(Url))); } 
        }

        private string _savePath = string.Empty;
        public string SavePath 
        { 
            get => _savePath; 
            set { _savePath = value; PropertyChanged?.Invoke(this, new(nameof(SavePath))); } 
        }

        private string _queue = "main";
        public string Queue
        {
            get => _queue;
            set { _queue = value; PropertyChanged?.Invoke(this, new(nameof(Queue))); }
        }

        private ObservableCollection<ChunkViewModel> _chunks = new();
        public ObservableCollection<ChunkViewModel> Chunks { get => _chunks; }

        private string _fileName = string.Empty;
        public string FileName 
        { 
            get => _fileName; 
            set { _fileName = value; PropertyChanged?.Invoke(this, new(nameof(FileName))); } 
        }

        private string _status = string.Empty;
        public string Status 
        { 
            get => _status; 
            set { _status = value; PropertyChanged?.Invoke(this, new(nameof(Status))); } 
        }

        private double _progress;
        public double Progress 
        { 
            get => _progress; 
            set { _progress = value; PropertyChanged?.Invoke(this, new(nameof(Progress))); } 
        }

        private string _percentageText = "0%";
        public string PercentageText 
        { 
            get => _percentageText; 
            set { _percentageText = value; PropertyChanged?.Invoke(this, new(nameof(PercentageText))); } 
        }

        private string _totalSizeText = "";
        public string TotalSizeText 
        { 
            get => _totalSizeText; 
            set { _totalSizeText = value; PropertyChanged?.Invoke(this, new(nameof(TotalSizeText))); } 
        }

        private string _remainingText = "";
        public string RemainingText 
        { 
            get => _remainingText; 
            set { _remainingText = value; PropertyChanged?.Invoke(this, new(nameof(RemainingText))); } 
        }

        public ulong? TotalSize { get; set; }
        public ulong DownloadedBytes { get; set; }
        public long? RemainingSeconds { get; set; }

        private DateTimeOffset? _lastTryAt;
        public DateTimeOffset? LastTryAt
        {
            get => _lastTryAt;
            set
            {
                _lastTryAt = value;
                PropertyChanged?.Invoke(this, new(nameof(LastTryAt)));
                PropertyChanged?.Invoke(this, new(nameof(LastTryText)));
            }
        }
        public string LastTryText => _lastTryAt.HasValue ? _lastTryAt.Value.ToLocalTime().ToString("yyyy-MM-dd HH:mm") : "--";

        private string _resumeCapabilityText = "Unknown";
        public string ResumeCapabilityText
        {
            get => _resumeCapabilityText;
            set { _resumeCapabilityText = value; PropertyChanged?.Invoke(this, new(nameof(ResumeCapabilityText))); }
        }

        private string _speedText = "0 B/s";
        public string SpeedText 
        { 
            get => _speedText; 
            set { _speedText = value; PropertyChanged?.Invoke(this, new(nameof(SpeedText))); } 
        }
    }

    [Microsoft.UI.Xaml.Data.Bindable]
    public class BatchLinkItemViewModel : System.ComponentModel.INotifyPropertyChanged
    {
        public event System.ComponentModel.PropertyChangedEventHandler? PropertyChanged;

        private bool _isSelected = true;
        public bool IsSelected
        {
            get => _isSelected;
            set { _isSelected = value; PropertyChanged?.Invoke(this, new(nameof(IsSelected))); }
        }

        private string _url = string.Empty;
        public string Url
        {
            get => _url;
            set { _url = value; PropertyChanged?.Invoke(this, new(nameof(Url))); }
        }

        private string _fileName = string.Empty;
        public string FileName
        {
            get => _fileName;
            set { _fileName = value; PropertyChanged?.Invoke(this, new(nameof(FileName))); }
        }

        private string _fileType = string.Empty;
        public string FileType
        {
            get => _fileType;
            set { _fileType = value; PropertyChanged?.Invoke(this, new(nameof(FileType))); }
        }

        private string _linkText = string.Empty;
        public string LinkText
        {
            get => _linkText;
            set { _linkText = value; PropertyChanged?.Invoke(this, new(nameof(LinkText))); }
        }

        public bool IsHtml { get; set; }
        public bool IsImage { get; set; }
    }

    public class BatchInteractiveLinkIncoming
    {
        [JsonPropertyName("url")]
        public string Url { get; set; } = string.Empty;

        [JsonPropertyName("file_name")]
        public string FileName { get; set; } = string.Empty;

        [JsonPropertyName("file_type")]
        public string FileType { get; set; } = string.Empty;

        [JsonPropertyName("link_text")]
        public string LinkText { get; set; } = string.Empty;
    }

    public class BatchInteractiveIncoming
    {
        [JsonPropertyName("page_url")]
        public string PageUrl { get; set; } = string.Empty;

        [JsonPropertyName("page_title")]
        public string PageTitle { get; set; } = string.Empty;

        [JsonPropertyName("links")]
        public List<BatchInteractiveLinkIncoming> Links { get; set; } = new();
    }

    [Microsoft.UI.Xaml.Data.Bindable]
    public class ChunkViewModel : System.ComponentModel.INotifyPropertyChanged
    {
        public event System.ComponentModel.PropertyChangedEventHandler? PropertyChanged;
        
        private double _progressWidth;
        public double ProgressWidth 
        { 
            get => _progressWidth; 
            set { _progressWidth = value; PropertyChanged?.Invoke(this, new(nameof(ProgressWidth))); } 
        }
    }

    public class ProgressWidthConverter : Microsoft.UI.Xaml.Data.IValueConverter
    {
        public object Convert(object value, Type targetType, object parameter, string language)
        {
            if (value is double ratio) return ratio * 19.0;
            return 0.0;
        }

        public object ConvertBack(object value, Type targetType, object parameter, string language)
        {
            throw new NotImplementedException();
        }
    }

    [Microsoft.UI.Xaml.Data.Bindable]
    public class QueueOrderItemViewModel : System.ComponentModel.INotifyPropertyChanged
    {
        public event System.ComponentModel.PropertyChangedEventHandler? PropertyChanged;
        private void OnPropertyChanged(string prop) => PropertyChanged?.Invoke(this, new System.ComponentModel.PropertyChangedEventArgs(prop));

        private int _orderIndex = 1;
        public int OrderIndex
        {
            get => _orderIndex;
            set { _orderIndex = value; OnPropertyChanged(nameof(OrderIndex)); OnPropertyChanged(nameof(OrderBadge)); }
        }
        public string OrderBadge => $"#{OrderIndex}";

        public ulong Id { get; set; }
        public string FileName { get; set; } = string.Empty;
        public string TotalSizeText { get; set; } = string.Empty;
        public string Status { get; set; } = string.Empty;
    }
}
