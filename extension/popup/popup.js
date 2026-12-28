let FoxLoaderCorePort = 2764;
let FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;

const POPUP_I18N = {
  en: {
    statsTitleActive: (n) => `${n} active download${n > 1 ? "s" : ""}`,
    statsSubActive: "Monitoring speed in background",
    statsTitleIdle: "FoxLoader Engine Idle",
    statsSubIdle: (n) => `${n} total tasks in database`,
    openApp: "Refresh Status",
    apiKeyLabel: "API Key",
    apiKeyDesc: "Required if enabled in Desktop",
    saveBtn: "Save",
    savedBtn: "Saved!",
    optionsHint: "Use the API Key and Port controls above to configure extension connection.",
    statusRefreshed: (port) => `Connected to FoxLoader core on port ${port}.`,
    interceptLabel: "Intercept Downloads",
    interceptDesc: "Forward browser downloads to FoxLoader",
    snifferLabel: "Media & Video Sniffer",
    snifferDesc: "Show download button on video players",
    capturFoxLoaderedia: "Captured Media",
    rescan: "Rescan",
    noMedia: "No media captured on this page yet",
    noMediaHint: "Play a video or audio stream on this page to capture it with FoxLoader",
    downloadAll: "Download All Captured Media",
    grabAll: "Grab All Links",
    grabAllDesc: "Extract links from page",
    addCustom: "Add Custom URL",
    addCustomDesc: "Download any link",
    urlPlaceholder: "Paste URL here (http://...)",
    addBtn: "Add",
    excludeSite: "Exclude Site",
    excluded: "Excluded",
    excludeTitleActive: "FoxLoader is disabled on this site. Click to re-enable.",
    excludeTitleInactive: "Click to prevent FoxLoader from intercepting on this domain.",
    options: "Options",
    connecting: "Connecting...",
    connected: "Connected",
    offline: "Offline",
    download: "Download",
    internalPage: "Browser Internal Page"
  },
  fa: {
    statsTitleActive: (n) => `${n} دانلود فعال در حال انجام`,
    statsSubActive: "پایش سرعت دانلود در پس‌زمینه",
    statsTitleIdle: "موتور دانلود آماده‌به‌کار",
    statsSubIdle: (n) => `${n} فایل در پایگاه داده ثبت شده`,
    openApp: "به‌روزرسانی وضعیت",
    apiKeyLabel: "کلید API",
    apiKeyDesc: "در صورت فعال‌بودن در نسخه دسکتاپ لازم است",
    saveBtn: "ذخیره",
    savedBtn: "ذخیره شد!",
    optionsHint: "از بخش کلید API و پورت برای تنظیم اتصال افزونه استفاده کنید.",
    statusRefreshed: (port) => `اتصال به هسته FoxLoader روی پورت ${port} برقرار است.`,
    interceptLabel: "رهگیری خودکار دانلودها",
    interceptDesc: "انتقال خودکار دانلودهای مرورگر به نرم‌افزار",
    snifferLabel: "شنودگر ویدیو و رسانه",
    snifferDesc: "نمایش دکمه دانلود روی پخش‌کننده‌های وب",
    capturFoxLoaderedia: "رسانه‌های شناسایی‌شده",
    rescan: "اسکن مجدد",
    noMedia: "هنوز رسانه‌ای در این صفحه شناسایی نشده",
    noMediaHint: "برای شناسایی توسط FoxLoader، ویدیو یا صدایی را پخش کنید",
    downloadAll: "دانلود تمام ویدیوها و رسانه‌ها",
    grabAll: "استخراج تمام لینک‌ها",
    grabAllDesc: "استخراج تمام لینک‌های درون صفحه (گربر FoxLoader)",
    addCustom: "افزودن دستی آدرس",
    addCustomDesc: "دانلود مستقیم هر نوع لینک اینترنتی",
    urlPlaceholder: "آدرس اینترنتی را وارد کنید (http://...)",
    addBtn: "افزودن",
    excludeSite: "استثنا کردن سایت",
    excluded: "استثنا شده",
    excludeTitleActive: "FoxLoader در این سایت غیرفعال است. جهت فعال‌سازی کلیک کنید.",
    excludeTitleInactive: "جهت غیرفعال کردن رهگیری FoxLoader در این سایت کلیک کنید.",
    options: "تنظیمات",
    connecting: "در حال اتصال...",
    connected: "متصل به FoxLoader",
    offline: "نرم‌افزار بسته است",
    download: "دانلود",
    internalPage: "صفحه داخلی مرورگر"
  },
  ku: {
    statsTitleActive: (n) => `${n} داونلۆدی چالاک بەڕێوەدەچێت`,
    statsSubActive: "چاودێریکردنی خێرایی لە پاشبنەما",
    statsTitleIdle: "مۆتۆری FoxLoader ئامادەیە",
    statsSubIdle: (n) => `${n} فایل لە داتابەیسدا تۆمارکراوە`,
    openApp: "نوێکردنەوەی دۆخ",
    apiKeyLabel: "کلیلی API",
    apiKeyDesc: "پێویستە ئەگەر لە بەرنامەی سەر مێز چالاک کرابێت",
    saveBtn: "پاشەکەوت",
    savedBtn: "پاشەکەوت کرا!",
    optionsHint: "بەشی کلیلی API و پۆرت بەکاربهێنە بۆ ڕێکخستنی پەیوەندی.",
    statusRefreshed: (port) => `پەیوەندیکردن بە مۆتۆری FoxLoader لەسەر پۆرتی ${port} سەرکەوتوو بوو.`,
    interceptLabel: "گرتنی خودکاری داونلۆدەکان",
    interceptDesc: "ناردنی داونلۆدی وێبگەڕ ڕاستەوخۆ بۆ FoxLoader",
    snifferLabel: "دۆزەرەوەی ڤیدیۆ و میدیا",
    snifferDesc: "پیشاندانی دوگمەی داونلۆد لەسەر پەخشکەرەکان",
    capturFoxLoaderedia: "میدیای دۆزراوە لەم پەڕەیە",
    rescan: "دووبارە پشکنین",
    noMedia: "تا ئێستا هیچ میدیایەک نەدۆزراوەتەوە",
    noMediaHint: "ڤیدیۆیەک یان دەنگێک لێبدە تا FoxLoader دەستنیشانی بکات",
    downloadAll: "داونلۆدکردنی هەموو میدیاکان",
    grabAll: "دەرهێنانی هەموو لینکەکان",
    grabAllDesc: "کۆکردنەوەی هەموو لینکەکانی ئەم پەڕەیە",
    addCustom: "زیادکردنی لینکی تایبەت",
    addCustomDesc: "داونلۆدکردنی هەر بەستەرێک بە دەستی",
    urlPlaceholder: "بەستەری ئینتەرنێت لێرە بنووسە (http://...)",
    addBtn: "زیادکردن",
    excludeSite: "جیاکردنەوەی ماڵپەڕ",
    excluded: "جیاکراوەتەوە",
    excludeTitleActive: "FoxLoader لەم ماڵپەڕە ناچالاکە. کلیک بکە بۆ چالاککردنەوە.",
    excludeTitleInactive: "کلیک بکە بۆ ڕێگریکردن لە گرتنی داونلۆد لەم دۆمەینە.",
    options: "ڕێکخستنەکان",
    connecting: "پەیوەست دەبێت...",
    connected: "پەیوەستە بە FoxLoader",
    offline: "بەرنامەکە داخراوە",
    download: "داونلۆد",
    internalPage: "پەڕەی ناوخۆیی وێبگەڕ"
  }
};

document.addEventListener("DOMContentLoaded", async () => {
  const container = document.querySelector(".FoxLoader-container");
  const statusPill = document.getElementById("connectionStatus");
  const statsCard = document.getElementById("statsCard");
  const statsTitle = document.getElementById("statsTitle");
  const statsSub = document.getElementById("statsSub");
  const interceptToggle = document.getElementById("interceptToggle");
  const snifferToggle = document.getElementById("snifferToggle");
  const interceptLabel = document.getElementById("interceptLabel");
  const interceptDesc = document.getElementById("interceptDesc");
  const snifferLabel = document.getElementById("snifferLabel");
  const snifferDesc = document.getElementById("snifferDesc");
  const capturFoxLoaderediaLabel = document.getElementById("capturFoxLoaderediaLabel");
  const mediaList = document.getElementById("mediaList");
  const mediaCountBadge = document.getElementById("mediaCountBadge");
  const refreshMediaBtn = document.getElementById("refreshMediaBtn");
  const downloadAllMediaBtn = document.getElementById("downloadAllMediaBtn");
  const downloadAllMediaContainer = document.getElementById("downloadAllMediaContainer");
  const batchGrabBtn = document.getElementById("batchGrabBtn");
  const grabLabel = document.getElementById("grabLabel");
  const grabDesc = document.getElementById("grabDesc");
  const quickAddUrlBtn = document.getElementById("quickAddUrlBtn");
  const addLabel = document.getElementById("addLabel");
  const addDesc = document.getElementById("addDesc");
  const quickAddContainer = document.getElementById("quickAddContainer");
  const quickUrlInput = document.getElementById("quickUrlInput");
  const pasteUrlBtn = document.getElementById("pasteUrlBtn");
  const submitQuickUrlBtn = document.getElementById("submitQuickUrlBtn");
  const quickAddFeedback = document.getElementById("quickAddFeedback");
  const currentDomainText = document.getElementById("currentDomainText");
  const toggleDomainExceptionBtn = document.getElementById("toggleDomainExceptionBtn");
  const openDesktopBtn = document.getElementById("openDesktopBtn");
  const openOptionsLink = document.getElementById("openOptionsLink");
  const apiKeyLabel = document.getElementById("apiKeyLabel");
  const apiKeyDesc = document.getElementById("apiKeyDesc");
  const popupStatusNotice = document.getElementById("popupStatusNotice");
  const langButtons = document.querySelectorAll(".lang-btn");

  let currentTab = null;
  let currentDomain = "";
  let capturFoxLoaderediaItems = [];
  let currentLang = "en";
  let lastStatusJobs = null;

  function showNotice(msg) {
    if (!popupStatusNotice) return;
    popupStatusNotice.textContent = msg;
    popupStatusNotice.classList.remove("hidden");
  }

  function isActiveJobStatus(statusText) {
    const s = String(statusText || "").toLowerCase();
    return s.startsWith("downloading") || s.startsWith("starting") || s.startsWith("resuming") || s.startsWith("connecting") || s.startsWith("finalizing");
  }

  function renderStatsCard(jobs) {
    const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
    const activeJobs = jobs.filter(j => isActiveJobStatus(j.status_text));
    statsCard.classList.remove("hidden");
    if (activeJobs.length > 0) {
      statsTitle.textContent = t.statsTitleActive(activeJobs.length);
      statsSub.textContent = t.statsSubActive;
    } else {
      statsTitle.textContent = t.statsTitleIdle;
      statsSub.textContent = t.statsSubIdle(jobs.length);
    }
  }

  // Load persisted extension configurations
  const storage = await chrome.storage.local.get([
    "interceptEnabled",
    "snifferEnabled",
    "linkDetectionEnabled",
    "excludedDomains",
    "extensionLang",
    "corePort",
    "apiKey"
  ]);

  currentLang = storage.extensionLang || "en";
  FoxLoaderCorePort = storage.corePort || 2764;
  FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;

  async function getAuthHeaders(extra = {}) {
    const st = await chrome.storage.local.get(["apiKey"]);
    const h = { "Content-Type": "application/json", ...extra };
    if (st && st.apiKey) {
      h["X-API-Key"] = st.apiKey;
      h["Authorization"] = `Bearer ${st.apiKey}`;
    }
    return h;
  }

  const apiKeyInput = document.getElementById("apiKeyInput");
  const saveApiKeyBtn = document.getElementById("saveApiKeyBtn");
  if (apiKeyInput) {
    apiKeyInput.value = storage.apiKey || "";
  }
  if (saveApiKeyBtn && apiKeyInput) {
    saveApiKeyBtn.addEventListener("click", async () => {
      const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
      const keyVal = apiKeyInput.value.trim();
      await chrome.storage.local.set({ apiKey: keyVal });
      saveApiKeyBtn.textContent = t.savedBtn;
      setTimeout(() => {
        const cur = POPUP_I18N[currentLang] || POPUP_I18N.en;
        saveApiKeyBtn.textContent = cur.saveBtn;
      }, 1500);
      checkFoxLoaderStatus();
    });
  }
  const portDisplay = document.getElementById("portDisplay");
  if (portDisplay) {
    portDisplay.textContent = `Port: ${FoxLoaderCorePort}`;
    portDisplay.addEventListener("click", async () => {
      const input = prompt("Enter FoxLoader Integration Server Port:", FoxLoaderCorePort);
      if (input) {
        const parsed = parseInt(input, 10);
        if (!isNaN(parsed) && parsed >= 1024 && parsed <= 65535) {
          FoxLoaderCorePort = parsed;
          FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;
          portDisplay.textContent = `Port: ${FoxLoaderCorePort}`;
          await chrome.storage.local.set({ corePort: FoxLoaderCorePort });
          checkFoxLoaderStatus();
        }
      }
    });
  }

  const interceptEnabled = storage.interceptEnabled !== false;
  const snifferEnabled = storage.snifferEnabled !== false;
  const excludedDomains = Array.isArray(storage.excludedDomains) ? storage.excludedDomains : [];

  interceptToggle.checked = interceptEnabled;
  snifferToggle.checked = snifferEnabled;

  function applyLanguage(lang) {
    currentLang = lang;
    const t = POPUP_I18N[lang] || POPUP_I18N.en;
    const isRtl = (lang === "fa" || lang === "ku");
    document.documentElement.lang = lang === 'ku' ? 'ckb' : lang;
    links.setLanguage(lang);

    if (container) {
      container.setAttribute("dir", isRtl ? "rtl" : "ltr");
    }

    // Update static labels
    if (interceptLabel) interceptLabel.textContent = t.interceptLabel;
    if (interceptDesc) interceptDesc.textContent = t.interceptDesc;
    if (snifferLabel) snifferLabel.textContent = t.snifferLabel;
    if (snifferDesc) snifferDesc.textContent = t.snifferDesc;
    if (capturFoxLoaderediaLabel) capturFoxLoaderediaLabel.textContent = t.capturFoxLoaderedia;
    if (refreshMediaBtn) refreshMediaBtn.textContent = t.rescan;
    if (downloadAllMediaBtn) downloadAllMediaBtn.textContent = t.downloadAll;
    if (grabLabel) grabLabel.textContent = t.grabAll;
    if (grabDesc) grabDesc.textContent = t.grabAllDesc;
    if (addLabel) addLabel.textContent = t.addCustom;
    if (addDesc) addDesc.textContent = t.addCustomDesc;
    if (quickUrlInput) quickUrlInput.placeholder = t.urlPlaceholder;
    if (submitQuickUrlBtn) submitQuickUrlBtn.textContent = t.addBtn;
    if (openDesktopBtn) openDesktopBtn.textContent = t.openApp;
    if (openOptionsLink) openOptionsLink.textContent = t.options;
    if (apiKeyLabel) apiKeyLabel.textContent = t.apiKeyLabel;
    if (apiKeyDesc) apiKeyDesc.textContent = t.apiKeyDesc;
    if (saveApiKeyBtn) saveApiKeyBtn.textContent = t.saveBtn;

    langButtons.forEach(btn => {
      const isSelected = btn.getAttribute("data-lang") === lang;
      btn.classList.toggle("active", isSelected);
      btn.setAttribute("aria-pressed", String(isSelected));
    });

    if (lastStatusJobs) {
      statusPill.className = "status-pill online";
      statusPill.querySelector(".status-text").textContent = t.connected;
      renderStatsCard(lastStatusJobs);
    }

    updateDomainButtonState();
    renderMediaList(capturFoxLoaderediaItems);
  }

  // Query active browser tab
  try {
    const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
    if (tabs && tabs[0]) {
      currentTab = tabs[0];
      if (currentTab.url && (currentTab.url.startsWith("http://") || currentTab.url.startsWith("https://"))) {
        const parsed = new URL(currentTab.url);
        currentDomain = parsed.hostname;
        currentDomainText.textContent = currentDomain;
      } else {
        const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
        currentDomainText.textContent = t.internalPage;
        toggleDomainExceptionBtn.disabled = true;
      }
    }
  } catch (err) {
    console.error("Failed to query active tab:", err);
  }

  const links = await createLinkPanel(currentTab, storage);
  langButtons.forEach(btn => {
    btn.addEventListener('click', async () => {
      const selected = btn.dataset.lang;
      if (selected && POPUP_I18N[selected]) {
        applyLanguage(selected);
        await chrome.storage.local.set({ extensionLang: selected });
        await checkFoxLoaderStatus();
      }
    });
  });

  function updateDomainButtonState() {
    if (!currentDomain) return;
    const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
    const isExcluded = FoxLoaderLinks.excluded(currentDomain, excludedDomains);
    const inherited = isExcluded && !excludedDomains.includes(currentDomain);
    toggleDomainExceptionBtn.disabled = inherited;
    if (isExcluded) {
      toggleDomainExceptionBtn.textContent = t.excluded;
      toggleDomainExceptionBtn.classList.add("active");
      toggleDomainExceptionBtn.title = inherited ? excludedDomains.find(domain => FoxLoaderLinks.excluded(currentDomain, [domain])) : t.excludeTitleActive;
    } else {
      toggleDomainExceptionBtn.textContent = t.excludeSite;
      toggleDomainExceptionBtn.classList.remove("active");
      toggleDomainExceptionBtn.title = t.excludeTitleInactive;
    }
  }

  // Intercept & sniffer setting updates
  interceptToggle.addEventListener("change", async () => {
    await chrome.storage.local.set({ interceptEnabled: interceptToggle.checked });
  });

  snifferToggle.addEventListener("change", async () => {
    await chrome.storage.local.set({ snifferEnabled: snifferToggle.checked });
  });

  toggleDomainExceptionBtn.addEventListener("click", async () => {
    if (!currentDomain) return;
    const idx = excludedDomains.indexOf(currentDomain);
    if (idx > -1) {
      excludedDomains.splice(idx, 1);
    } else {
      excludedDomains.push(currentDomain);
    }
    await chrome.storage.local.set({ excludedDomains });
    updateDomainButtonState();
  });

  // Query FoxLoader core daemon status
  let statusRevision = 0;
  async function checkFoxLoaderStatus() {
    const revision = ++statusRevision;
    const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
    statusPill.className = "status-pill offline";
    statusPill.querySelector(".status-text").textContent = t.connecting;

    try {
      const authHeaders = await getAuthHeaders();
      const response = await fetch(`${FoxLoader_CORE_URL}/status`, { method: "GET", headers: authHeaders, signal: AbortSignal.timeout(5000) });
      if (response.ok) {
        const jobs = await response.json();
        if (revision !== statusRevision) return;
        lastStatusJobs = Array.isArray(jobs) ? jobs : [];
        statusPill.className = "status-pill online";
        statusPill.querySelector(".status-text").textContent = t.connected;
        renderStatsCard(lastStatusJobs);
      } else {
        throw new Error("Core offline");
      }
    } catch {
      if (revision !== statusRevision) return;
      lastStatusJobs = null;
      statusPill.className = "status-pill offline";
      statusPill.querySelector(".status-text").textContent = t.offline;
      statsCard.classList.add("hidden");
    }
  }

  statusPill.addEventListener("click", checkFoxLoaderStatus);

  // Retrieve media captured on active tab
  async function loadCapturFoxLoaderedia() {
    if (!currentTab?.id) return;
    try {
      const response = await chrome.tabs.sendMessage(currentTab.id, { action: "get_captured_media" });
      if (response && Array.isArray(response.media)) {
        capturFoxLoaderediaItems = response.media;
        renderMediaList(capturFoxLoaderediaItems);
      }
    } catch {
      renderMediaList([]);
    }
  }

  function renderMediaList(items) {
    const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
    mediaCountBadge.textContent = items.length;
    if (items.length === 0) {
      const empty = document.createElement("div");
      empty.className = "empty-state";

      const icon = document.createElement("div");
      icon.className = "empty-icon";
      icon.textContent = "🎬";

      const textEl = document.createElement("div");
      textEl.className = "empty-text";
      textEl.textContent = t.noMedia;

      const hintEl = document.createElement("div");
      hintEl.className = "empty-hint";
      hintEl.textContent = t.noMediaHint;

      empty.append(icon, textEl, hintEl);
      mediaList.replaceChildren(empty);
      downloadAllMediaContainer.classList.add("hidden");
      return;
    }

    downloadAllMediaContainer.classList.remove("hidden");
    mediaList.replaceChildren();

    items.forEach((item, index) => {
      const el = document.createElement("div");
      el.className = "media-item";

      const ext = item.ext || "mp4";
      const tagClass = ext.toLowerCase().replace(/[^a-z0-9]/g, "");
      const tagLabel = item.kind === "stream" ? `${item.streamType || ext.toUpperCase()} STREAM` : ext.toUpperCase();
      const titleText = item.title || (item.kind === "stream" ? "Media Playlist" : "Video Stream");

      const info = document.createElement("div");
      info.className = "media-info";

      const nameEl = document.createElement("div");
      nameEl.className = "media-name";
      nameEl.title = item.title || item.url || "";
      nameEl.textContent = titleText;

      const tagsEl = document.createElement("div");
      tagsEl.className = "media-tags";

      const tagEl = document.createElement("span");
      tagEl.className = tagClass ? `media-tag ${tagClass}` : "media-tag";
      tagEl.textContent = tagLabel;
      tagsEl.appendChild(tagEl);

      if (item.size) {
        const sizeEl = document.createElement("span");
        sizeEl.className = "media-size";
        sizeEl.textContent = String(item.size);
        tagsEl.appendChild(sizeEl);
      }

      info.append(nameEl, tagsEl);

      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-download-sm";
      btn.dataset.index = String(index);
      btn.textContent = t.download;
      btn.addEventListener("click", () => {
        downloadSingleMedia(item);
      });

      el.append(info, btn);
      mediaList.appendChild(el);
    });
  }

  async function downloadSingleMedia(item) {
    try {
      const authHeaders = await getAuthHeaders();
      const res = await fetch(`${FoxLoader_CORE_URL}/add_interactive`, {
        method: "POST",
        headers: authHeaders,
        body: JSON.stringify({
          url: item.url,
          file_name: item.title ? `${item.title}.${item.ext || "mp4"}` : "video.mp4"
        }),
        signal: AbortSignal.timeout(5000)
      });
      if (!res.ok) {
        alert(`FoxLoader rejected the request (HTTP ${res.status}).`);
        return;
      }
      window.close();
    } catch {
      alert("Failed to send download to FoxLoader. Ensure desktop app is running.");
    }
  }

  downloadAllMediaBtn.addEventListener("click", async () => {
    if (capturFoxLoaderediaItems.length === 0) return;
    const batch = capturFoxLoaderediaItems.map(item => ({
      url: item.url,
      file_name: item.title ? `${item.title}.${item.ext || "mp4"}` : "media_download",
      save_path: "",
      start_immediately: true,
      queue: "main"
    }));

    try {
      const authHeaders = await getAuthHeaders();
      const res = await fetch(`${FoxLoader_CORE_URL}/batch_add`, {
        method: "POST",
        headers: authHeaders,
        body: JSON.stringify({ items: batch }),
        signal: AbortSignal.timeout(5000)
      });
      if (!res.ok) {
        alert(`FoxLoader rejected batch media (HTTP ${res.status}).`);
        return;
      }
      window.close();
    } catch {
      alert("Failed to add batch media to FoxLoader.");
    }
  });

  refreshMediaBtn.addEventListener("click", loadCapturFoxLoaderedia);

  // In-Page Link Grabber Modal Trigger
  batchGrabBtn.addEventListener("click", async () => {
    if (!currentTab?.id) return;
    try {
      await chrome.tabs.sendMessage(currentTab.id, { action: "open_batch_modal" });
      window.close();
    } catch {
      alert("Could not open Link Grabber on this tab (internal or restricted page).");
    }
  });

  // Manual URL Add section
  quickAddUrlBtn.addEventListener("click", () => {
    quickAddContainer.classList.toggle("hidden");
    if (!quickAddContainer.classList.contains("hidden")) {
      quickUrlInput.focus();
    }
  });

  pasteUrlBtn.addEventListener("click", async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text) {
        quickUrlInput.value = text.trim();
      }
    } catch {
      quickUrlInput.focus();
    }
  });

  submitQuickUrlBtn.addEventListener("click", async () => {
    const url = quickUrlInput.value.trim();
    if (!url) return;

    quickAddFeedback.textContent = "Sending to FoxLoader...";
    try {
      let fileName = "downloaded_file";
      try {
        const parsed = new URL(url);
        fileName = parsed.pathname.split("/").pop() || "downloaded_file";
        fileName = decodeURIComponent(fileName.split("?")[0]);
      } catch {}

      const authHeaders = await getAuthHeaders();
      const res = await fetch(`${FoxLoader_CORE_URL}/add_interactive`, {
        method: "POST",
        headers: authHeaders,
        body: JSON.stringify({ url, file_name: fileName })
      });

      if (res.ok) {
        quickAddFeedback.textContent = "Sent to FoxLoader!";
        setTimeout(() => window.close(), 600);
      } else {
        quickAddFeedback.textContent = "FoxLoader rejected the request.";
      }
    } catch {
      quickAddFeedback.textContent = "Failed. Is FoxLoader desktop app running?";
    }
  });

  quickUrlInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      submitQuickUrlBtn.click();
    }
  });

  openOptionsLink.addEventListener("click", (e) => {
    e.preventDefault();
    const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
    showNotice(t.optionsHint);
    if (apiKeyInput) apiKeyInput.focus();
  });

  openDesktopBtn.addEventListener("click", async () => {
    await checkFoxLoaderStatus();
    if (lastStatusJobs) {
      const t = POPUP_I18N[currentLang] || POPUP_I18N.en;
      showNotice(t.statusRefreshed(FoxLoaderCorePort));
    }
  });

  // Initialize language and load states
  applyLanguage(currentLang);
  chrome.runtime.onMessage.addListener((msg, sender) => {
    if (msg.action === 'discovery_updated' && currentTab?.id === sender.tab?.id) {
      links.refresh();
      if (msg.mediaChanged) loadCapturFoxLoaderedia();
    }
  });
  await Promise.all([checkFoxLoaderStatus(), loadCapturFoxLoaderedia(), links.refresh()]);
});
