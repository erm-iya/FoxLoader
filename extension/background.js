let FoxLoaderCorePort = 2764;
let FoxLoaderApiKey = "";
let FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;

function getFoxLoaderHeaders(customHeaders = {}) {
    const headers = { "Content-Type": "application/json", ...customHeaders };
    if (FoxLoaderApiKey) {
        headers["X-API-Key"] = FoxLoaderApiKey;
        headers["Authorization"] = `Bearer ${FoxLoaderApiKey}`;
    }
    return headers;
}

function normalizeHost(raw) {
    return String(raw || "").trim().toLowerCase().replace(/\.+$/, "");
}

// Exact hostname or subdomain boundary match; prevents `notexample.test` matching `example.test` (E06).
function isHostInList(hostname, list) {
    const host = normalizeHost(hostname);
    if (!host || !Array.isArray(list)) return false;
    return list.some(entry => {
        const rule = normalizeHost(entry).replace(/^\*\./, "").replace(/^\./, "");
        if (!rule) return false;
        return host === rule || host.endsWith(`.${rule}`);
    });
}

function extractUrlHost(rawUrl) {
    try {
        return normalizeHost(new URL(rawUrl).hostname);
    } catch {
        return "";
    }
}

// Strips Windows or POSIX directory prefixes so only the basename is sent as `file_name` (E11).
function extractBasename(rawName, fallbackUrl) {
    let candidate = String(rawName || "").trim();
    if (candidate) {
        const parts = candidate.split(/[\\/]/);
        candidate = parts[parts.length - 1] || "";
    }
    if (!candidate && fallbackUrl) {
        try {
            const parsed = new URL(fallbackUrl);
            const seg = parsed.pathname.split("/").pop() || "";
            candidate = decodeURIComponent(seg.split("?")[0]);
        } catch {}
    }
    return candidate || "downloaded_file";
}

function matchesConfiguredFileTypes(fileName, fileTypesStr) {
    if (!fileTypesStr || typeof fileTypesStr !== "string") return true;
    const tokens = fileTypesStr.trim().split(/\s+/).filter(Boolean).map(t => t.toLowerCase());
    if (tokens.length === 0) return true;
    const dotIdx = fileName.lastIndexOf(".");
    if (dotIdx < 0 || dotIdx === fileName.length - 1) return true;
    const ext = fileName.slice(dotIdx + 1).toLowerCase();
    return tokens.some(tok => tok.endsWith("*") ? ext.startsWith(tok.slice(0, -1)) : ext === tok);
}

function parseDomainRules(raw) {
    if (Array.isArray(raw)) return raw;
    if (typeof raw !== "string") return [];
    return raw.split(/[\s,;]+/).map(s => s.trim()).filter(Boolean);
}

async function syncDesktopRulesIfNeeded() {
    try {
        const resp = await fetch(`${FoxLoader_CORE_URL}/settings`, {
            method: "GET",
            headers: getFoxLoaderHeaders(),
            signal: AbortSignal.timeout(1500)
        });
        if (!resp.ok) return;
        const settings = await resp.json();
        await chrome.storage.local.set({
            coreFileTypes: settings.file_types || "",
            coreWhitelistDomains: parseDomainRules(settings.whitelist_domains)
        });
    } catch {
        // Offline core: keep cached rules without blocking interception flow.
    }
}

chrome.storage.local.get(["corePort", "apiKey"], (res) => {
    if (res) {
        if (res.corePort) {
            FoxLoaderCorePort = res.corePort;
            FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;
        }
        if (res.apiKey) {
            FoxLoaderApiKey = res.apiKey;
        }
    }
});

chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "local") {
        if (changes.corePort) {
            FoxLoaderCorePort = changes.corePort.newValue || 2764;
            FoxLoader_CORE_URL = `http://127.0.0.1:${FoxLoaderCorePort}`;
        }
        if (changes.apiKey) {
            FoxLoaderApiKey = changes.apiKey.newValue || "";
        }
    }
});

// Setup context menus on installation
chrome.runtime.onInstalled.addListener(() => {
    chrome.contextMenus.create({
        id: "FoxLoader_download_link",
        title: "Download with FoxLoader",
        contexts: ["link", "video", "audio", "image", "selection"]
    });
    chrome.contextMenus.create({
        id: "FoxLoader_download_all",
        title: "Download all links on page with FoxLoader",
        contexts: ["page"]
    });
});

// Handle context menu clicks
chrome.contextMenus.onClicked.addListener(async (info, tab) => {
    if (info.menuItemId === "FoxLoader_download_link") {
        const url = info.linkUrl || info.srcUrl || info.selectionText?.trim();
        if (url && (url.startsWith("http://") || url.startsWith("https://"))) {
            const fileName = extractBasename("", url);
            await sendToCore(url, fileName);
        }
    } else if (info.menuItemId === "FoxLoader_download_all") {
        if (tab?.id) {
            chrome.tabs.sendMessage(tab.id, { action: "collect_all_links_for_FoxLoader" }, () => {
                if (chrome.runtime.lastError) {
                    console.log("Could not communicate with tab:", chrome.runtime.lastError.message);
                }
            });
        }
    }
});

// Handle messages from content script & popup
chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
    if (msg.action === 'review_download_link') {
        const senderPath = String(sender?.url || '').split(/[?#]/)[0];
        if (senderPath !== chrome.runtime.getURL('popup/popup.html')) return;
        (async () => {
            try {
                // In MV3 service workers, `currentWindow: true` can resolve to a different browser window
                // when multiple windows or DevTools are open; verify the exact popup tab via tabs.get first.
                let tab = null;
                if (typeof chrome.tabs.get === 'function' && Number.isInteger(msg.tabId)) {
                    tab = await chrome.tabs.get(msg.tabId).catch(() => null);
                }
                if (!tab) {
                    const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true });
                    tab = activeTab || null;
                }
                if (!tab || tab.id !== msg.tabId || tab.active === false) {
                    return sendResponse({ state: 'stale' });
                }
                const link = await chrome.tabs.sendMessage(tab.id, {
                    action: 'resolve_download_link', url: msg.url, file_name: msg.file_name
                }, { frameId: 0 });
                if (!link || link.url !== msg.url || link.file_name !== msg.file_name) {
                    return sendResponse({ state: 'stale' });
                }
                const { corePort = 2764, apiKey } = await chrome.storage.local.get(['corePort', 'apiKey']);
                const headers = { 'Content-Type': 'application/json' };
                if (apiKey) {
                    headers['X-API-Key'] = apiKey;
                    headers['Authorization'] = `Bearer ${apiKey}`;
                }
                try {
                    const response = await fetch(`http://127.0.0.1:${corePort}/add_interactive`, {
                        method: 'POST', headers, signal: AbortSignal.timeout(5000),
                        body: JSON.stringify({ url: link.url, file_name: link.file_name })
                    });
                    const body = (await response.text()).trim();
                    const accepted = response.ok && (body === 'OK' || body === '"OK"' || body === '');
                    return sendResponse({ state: accepted ? 'sent' : 'error' });
                } catch {
                    if (typeof chrome.runtime.sendNativeMessage === 'function') {
                        const nativeRes = await sendNativeMessageAsync({
                            action: 'add_interactive',
                            url: link.url,
                            file_name: link.file_name
                        });
                        if (nativeRes.accepted) {
                            return sendResponse({ state: 'sent' });
                        }
                    }
                    return sendResponse({ state: 'error' });
                }
            } catch {
                sendResponse({ state: 'error' });
            }
        })();
        return true;
    }

    (async () => {
        if (msg.action === "download_media") {
            const result = await sendToCore(msg.url, extractBasename(msg.title || "video.mp4", msg.url));
            sendResponse({ success: result.accepted, via: result.via, error: result.error });
        } else if (msg.action === "batch_links_collected_advanced" && msg.items?.length > 0) {
            const queue = msg.queue || "main";
            const items = msg.items.map(it => ({
                url: it.url,
                file_name: extractBasename(it.file_name || "", it.url),
                save_path: it.save_path || "",
                start_immediately: false,
                queue
            }));
            const result = await postBatchAdd(items, queue);
            sendResponse(result);
        } else if (msg.action === "batch_links_collected" && msg.links?.length > 0) {
            const queue = msg.queue || "main";
            const items = msg.links.map(l => ({
                url: l,
                file_name: extractBasename("", l),
                save_path: "",
                start_immediately: false,
                queue
            }));
            const result = await postBatchAdd(items, queue);
            sendResponse(result);
        } else if (msg.action === "batch_interactive_ready" && msg.links?.length > 0) {
            const result = await sendBatchInteractiveToCore(msg.page_url, msg.page_title, msg.links);
            sendResponse({ success: result.accepted, via: result.via, error: result.error });
        } else if (msg.action === "discovery_updated" || msg.action === "media_detected") {
            if (sender.tab?.id) {
                const countStr = msg.count > 999 ? '999+' : msg.count > 0 ? String(msg.count) : "";
                await chrome.action.setBadgeText({ text: countStr, tabId: sender.tab.id });
                await chrome.action.setBadgeBackgroundColor({ color: "#00B4D8", tabId: sender.tab.id });
            }
            sendResponse({ success: true });
        }
    })();
    return true;
});

async function postBatchAdd(items, queue) {
    try {
        const response = await fetch(`${FoxLoader_CORE_URL}/batch_add`, {
            method: "POST",
            headers: getFoxLoaderHeaders(),
            body: JSON.stringify({ items }),
            signal: AbortSignal.timeout(5000)
        });
        if (!response.ok) {
            const errText = await response.text().catch(() => "");
            showNotification("FoxLoader Rejected Batch", `HTTP ${response.status} ${errText}`.trim());
            return { success: false, error: `HTTP ${response.status}` };
        }
        showNotification("FoxLoader Batch Download Added", `Added ${items.length} link(s) to ${queue}.`);
        return { success: true };
    } catch {
        showNotification("FoxLoader Offline", "Could not connect to FoxLoader Core.");
        return { success: false, error: "offline" };
    }
}

// Listen to browser downloads for interception.
// Browser download is NEVER canceled/erased until FoxLoader confirms receipt (E01).
chrome.downloads.onCreated.addListener(async (downloadItem) => {
    const rawUrl = downloadItem.finalUrl || downloadItem.url;
    if (!rawUrl || rawUrl.startsWith("blob:") || rawUrl.startsWith("data:")) {
        return;
    }

    const storage = await chrome.storage.local.get([
        "interceptEnabled",
        "excludedDomains",
        "coreFileTypes",
        "coreWhitelistDomains"
    ]);
    if (storage.interceptEnabled === false) {
        return;
    }

    const excluded = [
        ...(Array.isArray(storage.excludedDomains) ? storage.excludedDomains : []),
        ...(Array.isArray(storage.coreWhitelistDomains) ? storage.coreWhitelistDomains : [])
    ];
    const destHost = extractUrlHost(rawUrl);
    const referrerHost = extractUrlHost(downloadItem.referrer);
    if (isHostInList(destHost, excluded) || isHostInList(referrerHost, excluded)) {
        return;
    }

    const fileName = extractBasename(downloadItem.filename, rawUrl);
    if (storage.coreFileTypes && !matchesConfiguredFileTypes(fileName, storage.coreFileTypes)) {
        return;
    }

    // Deliver first; keep native browser download alive on offline/error/rejection (E01).
    const delivery = await sendToCore(rawUrl, fileName);
    if (!delivery.accepted) {
        return;
    }

    try {
        await chrome.downloads.cancel(downloadItem.id);
        await chrome.downloads.erase({ id: downloadItem.id });
    } catch (e) {
        console.error("Failed to cancel handed-off browser download:", e);
    }

    void syncDesktopRulesIfNeeded();
});

function sendNativeMessageAsync(payload) {
    return new Promise((resolve) => {
        try {
            chrome.runtime.sendNativeMessage("com.ermiya.downloadmanager", payload, (response) => {
                if (chrome.runtime.lastError) {
                    resolve({ accepted: false, via: "native", error: chrome.runtime.lastError.message });
                } else if (response && response.status === "ok") {
                    resolve({ accepted: true, via: "native", error: null });
                } else {
                    resolve({ accepted: false, via: "native", error: response?.error || "rejected" });
                }
            });
        } catch (e) {
            resolve({ accepted: false, via: "native", error: String(e) });
        }
    });
}

async function sendToCore(url, fileName) {
    const cleanName = extractBasename(fileName, url);
    const payload = {
        url,
        file_name: cleanName
    };

    try {
        const response = await fetch(`${FoxLoader_CORE_URL}/add_interactive`, {
            method: "POST",
            headers: getFoxLoaderHeaders(),
            body: JSON.stringify(payload),
            signal: AbortSignal.timeout(3500)
        });

        if (response.ok) {
            showNotification("FoxLoader", `Intercepted: ${cleanName}\nPrompting FoxLoader window...`);
            return { accepted: true, via: "http", error: null };
        }
        const errMsg = `HTTP ${response.status}`;
        showNotification("FoxLoader Rejected Request", `${cleanName}: ${errMsg}`);
        return { accepted: false, via: "http", error: errMsg };
    } catch {
        // Core is unreachable over HTTP; try Native Host before giving up.
    }

    const nativeResult = await sendNativeMessageAsync({
        action: "add_interactive",
        url,
        file_name: cleanName
    });
    if (nativeResult.accepted) {
        showNotification("FoxLoader Starting", `Intercepted: ${cleanName}\nStarting FoxLoader...`);
    } else {
        showNotification("FoxLoader Offline", "Could not connect to FoxLoader. Browser download kept active.");
    }
    return nativeResult;
}

async function sendBatchInteractiveToCore(pageUrl, pageTitle, links) {
    const payload = {
        page_url: pageUrl || "",
        page_title: pageTitle || "",
        links: links
    };

    try {
        const response = await fetch(`${FoxLoader_CORE_URL}/add_batch_interactive`, {
            method: "POST",
            headers: getFoxLoaderHeaders(),
            body: JSON.stringify(payload),
            signal: AbortSignal.timeout(2500)
        });

        if (response.ok) {
            await chrome.storage.local.remove("pendingBatchInteractive").catch(() => {});
            showNotification("FoxLoader", `Found ${links.length} link(s) on page.\nOpening FoxLoader Selection Dialog...`);
            return { accepted: true, via: "http", error: null };
        }
        await chrome.storage.local.set({ pendingBatchInteractive: payload }).catch(() => {});
        showNotification("FoxLoader Rejected Batch", `HTTP ${response.status}. Links saved for retry.`);
        return { accepted: false, via: "http", error: `HTTP ${response.status}` };
    } catch {
        // Core offline: forward the full batch payload via Native Host and retain until accepted (E04).
        await chrome.storage.local.set({ pendingBatchInteractive: payload }).catch(() => {});
    }

    const nativeResult = await sendNativeMessageAsync({
        action: "add_batch_interactive",
        page_url: payload.page_url,
        links: payload.links
    });
    if (nativeResult.accepted) {
        await chrome.storage.local.remove("pendingBatchInteractive").catch(() => {});
        showNotification("FoxLoader Starting", "Starting FoxLoader to process batch links...");
    } else {
        showNotification("FoxLoader Offline", "Batch links retained locally. Start FoxLoader and retry.");
    }
    return nativeResult;
}

function showNotification(title, message) {
    chrome.notifications.create({
        type: "basic",
        iconUrl: "icons/icon-48.png",
        title,
        message
    });
}
