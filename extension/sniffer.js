// FoxLoader - Media Sniffer & Unified Desktop Link Grabber
(function () {
    const capturFoxLoaderediaMap = new Map();
    let isSnifferEnabled = false;
    const linkIndex = FoxLoaderLinks.createIndex(notifyDiscovery);
    const settingsKeys = ['linkDetectionEnabled', 'excludedDomains', 'snifferEnabled'];
    const settings = {};

    function notifyDiscovery(mediaChanged = false) {
        const media = new Set(Array.from(capturFoxLoaderediaMap.keys(), url => url.split('#')[0]));
        let count = linkIndex.count;
        for (const url of media) if (!linkIndex.has(url)) count++;
        // Keep page URLs in this tab until the popup requests a page of results.
        if (chrome.runtime.id) chrome.runtime.sendMessage({ action: 'discovery_updated', count, mediaChanged }).catch(() => {});
    }

    chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
        if (msg.action === 'get_download_links') {
            sendResponse(linkIndex.page(msg.query, msg.index));
        } else if (msg.action === 'resolve_download_link') {
            sendResponse(linkIndex.resolve(msg.url, msg.file_name));
        } else if (msg.action === "get_captured_media") {
            scanMediaElements();
            sendResponse({ media: Array.from(capturFoxLoaderediaMap.values()) });
            return true;
        } else if (msg.action === "collect_all_links_for_FoxLoader" || msg.action === "open_batch_modal" || msg.action === "collect_all_links") {
            // Unified Grabber path sends discovered page links to FoxLoader Desktop (E12).
            const links = extractAllLinksFromPage();
            chrome.runtime.sendMessage({
                action: "batch_interactive_ready",
                page_url: window.location.href,
                page_title: document.title,
                links: links
            }).catch(() => {});
            sendResponse({ success: true, links: links });
            return true;
        }
    });

    function extractAllLinksFromPage() {
        const rawLinks = Array.from(document.querySelectorAll('a[href]'));
        const discovered = [];
        const seen = new Set();

        for (const a of rawLinks) {
            const href = a.getAttribute('href');
            if (!href || href.startsWith('#') || href.startsWith('javascript:') || href.startsWith('mailto:')) continue;

            let absUrl = "";
            try {
                absUrl = new URL(href, window.location.href).href;
            } catch {
                continue;
            }

            if (seen.has(absUrl)) continue;
            seen.add(absUrl);

            let fileName = "file";
            try {
                const u = new URL(absUrl);
                fileName = u.pathname.split('/').pop() || "file";
                fileName = decodeURIComponent(fileName.split('?')[0]);
            } catch {}

            const ext = fileName.includes('.') ? ('.' + fileName.split('.').pop().toLowerCase()) : "";
            let fileType = "Document";
            if (['.jpg', '.jpeg', '.png', '.gif', '.webp', '.svg', '.bmp'].includes(ext)) fileType = "Image";
            else if (['.zip', '.rar', '.7z', '.tar', '.gz', '.iso'].includes(ext)) fileType = "Compressed";
            else if (['.mp4', '.mkv', '.avi', '.mov', '.webm', '.flv', '.m3u8', '.mpd'].includes(ext)) fileType = "Video";
            else if (['.mp3', '.wav', '.flac', '.ogg', '.m4a'].includes(ext)) fileType = "Music";
            else if (['.exe', '.msi', '.apk', '.dmg', '.pkg', '.deb'].includes(ext)) fileType = "Program";
            else if (['.html', '.htm', '.php', '.asp', '.aspx'].includes(ext) || !ext) fileType = "HTML Page";

            const linkText = (a.innerText || a.getAttribute('title') || fileName).trim().replace(/\s+/g, ' ');

            discovered.push({
                url: absUrl,
                file_name: fileName,
                file_type: fileType,
                link_text: linkText
            });
        }

        for (const [mUrl, mInfo] of capturFoxLoaderediaMap.entries()) {
            if (!seen.has(mUrl)) {
                seen.add(mUrl);
                discovered.push({
                    url: mUrl,
                    file_name: (mInfo.title || "media") + "." + (mInfo.ext || "mp4"),
                    file_type: mInfo.kind === "stream" ? `${mInfo.streamType || "HLS"} Stream` : "Video",
                    link_text: mInfo.title || "Media Stream"
                });
            }
        }

        return discovered;
    }

    function cleanUrl(rawUrl) {
        if (!rawUrl) return "";
        try {
            return new URL(rawUrl, window.location.href).href;
        } catch {
            return rawUrl;
        }
    }

    function extractMediaInfo(srcUrl, element) {
        const fullUrl = cleanUrl(srcUrl);
        if (!fullUrl || fullUrl.startsWith('data:') || (fullUrl.startsWith('blob:') && !fullUrl.includes('m3u8'))) {
            return null;
        }

        let ext = "mp4";
        let kind = "media";
        let streamType = "";
        try {
            const path = new URL(fullUrl).pathname.toLowerCase();
            if (path.endsWith('.m3u8')) {
                ext = "m3u8";
                kind = "stream";
                streamType = "HLS";
            } else if (path.endsWith('.mpd')) {
                ext = "mpd";
                kind = "stream";
                streamType = "DASH";
            } else if (path.endsWith('.webm')) ext = "webm";
            else if (path.endsWith('.mkv')) ext = "mkv";
            else if (path.endsWith('.mp3')) ext = "mp3";
            else if (path.endsWith('.wav')) ext = "wav";
            else if (path.endsWith('.flac')) ext = "flac";
            else if (path.endsWith('.ogg')) ext = "ogg";
            else if (element && element.tagName === 'AUDIO') ext = "mp3";
        } catch {}

        let title = document.title.replace(/[\\/:*?"<>|]/g, '').trim() || "media";
        if (title.length > 50) title = title.substring(0, 50);

        return {
            url: fullUrl,
            title: title,
            ext: ext,
            kind: kind,
            streamType: streamType,
            size: element?.duration ? `${Math.round(element.duration)}s` : ""
        };
    }

    const mediaBadges = new Map();
    function registerMedia(info, videoEl) {
        if (!info) return;
        if (!capturFoxLoaderediaMap.has(info.url)) capturFoxLoaderediaMap.set(info.url, info);

        if (isSnifferEnabled && videoEl) {
            injectFloatingBadge(videoEl, info);
        }
    }

    function resolveElementMediaUrl(node) {
        if (!node) return '';
        if (node.currentSrc) return node.currentSrc;
        if (node.src) return node.src;
        const firstSource = Array.from(node.querySelectorAll('source')).find(s => s.src || s.getAttribute('src'));
        return firstSource ? (firstSource.src || firstSource.getAttribute('src')) : '';
    }

    function formatBadgeLabel(mediaInfo) {
        if (mediaInfo.kind === 'stream') {
            return `Download Stream (${mediaInfo.streamType || mediaInfo.ext.toUpperCase()})`;
        }
        return `Download (${mediaInfo.ext.toUpperCase()})`;
    }

    function injectFloatingBadge(videoEl, mediaInfo) {
        if (!videoEl || !videoEl.parentElement) return;

        const text = formatBadgeLabel(mediaInfo);
        const existing = mediaBadges.get(videoEl);
        if (existing?.parentElement === videoEl.parentElement) {
            const label = existing.querySelector('span');
            if (label && label.textContent !== text) label.textContent = text;
            existing.setAttribute('aria-label', text);
            return;
        }
        existing?.remove();

        const badge = document.createElement('button');
        badge.type = 'button';
        badge.className = 'FoxLoader-floating-badge';
        badge.setAttribute('aria-label', text);
        badge.style.cssText = `
            position: absolute !important;
            top: 12px !important;
            right: 12px !important;
            z-index: 2147483640 !important;
            background: rgba(15, 23, 42, 0.9) !important;
            border: 1px solid rgba(0, 180, 216, 0.6) !important;
            color: #ffffff !important;
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif !important;
            font-size: 12px !important;
            font-weight: 600 !important;
            padding: 6px 12px !important;
            border-radius: 8px !important;
            box-shadow: 0 4px 16px rgba(0, 0, 0, 0.4), 0 0 10px rgba(0, 180, 216, 0.3) !important;
            cursor: pointer !important;
            display: flex !important;
            align-items: center !important;
            gap: 7px !important;
            transition: all 0.25s ease !important;
            backdrop-filter: blur(8px) !important;
            opacity: 0.88 !important;
            user-select: none !important;
        `;

        const svgNs = 'http://www.w3.org/2000/svg';
        const icon = document.createElementNS(svgNs, 'svg');
        icon.setAttribute('width', '14');
        icon.setAttribute('height', '14');
        icon.setAttribute('viewBox', '0 0 24 24');
        icon.setAttribute('fill', '#00B4D8');
        icon.setAttribute('aria-hidden', 'true');
        const path = document.createElementNS(svgNs, 'path');
        path.setAttribute('d', 'M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z');
        icon.appendChild(path);

        const labelSpan = document.createElement('span');
        labelSpan.style.color = '#F8FAFC';
        labelSpan.textContent = text;
        badge.append(icon, labelSpan);

        badge.addEventListener('mouseenter', () => {
            badge.style.transform = 'scale(1.05)';
            badge.style.opacity = '1';
            badge.style.borderColor = '#00B4D8';
        });

        badge.addEventListener('mouseleave', () => {
            badge.style.transform = 'scale(1)';
            badge.style.opacity = '0.88';
        });

        badge.addEventListener('click', (e) => {
            e.stopPropagation();
            e.preventDefault();
            const live = extractMediaInfo(resolveElementMediaUrl(videoEl), videoEl);
            if (!live || !isSnifferEnabled || !videoEl.isConnected) return;
            chrome.runtime.sendMessage({
                action: "download_media",
                url: live.url,
                title: `${live.title}.${live.ext}`,
                kind: live.kind,
                streamType: live.streamType
            });
        });

        const parentPos = window.getComputedStyle(videoEl.parentElement).position;
        if (parentPos === 'static') {
            videoEl.parentElement.style.position = 'relative';
        }
        videoEl.parentElement.appendChild(badge);
        mediaBadges.set(videoEl, badge);
    }

    function scanMediaElements() {
        if (!isSnifferEnabled) return;
        const before = Array.from(capturFoxLoaderediaMap.keys());
        capturFoxLoaderediaMap.clear();
        const mediaNodes = document.querySelectorAll('video, audio');
        mediaNodes.forEach(node => {
            const src = resolveElementMediaUrl(node);
            if (src) {
                const info = extractMediaInfo(src, node);
                if (info) registerMedia(info, node);
            }

            node.querySelectorAll('source').forEach(s => {
                const sSrc = s.src || s.getAttribute('src');
                if (sSrc) {
                    const info = extractMediaInfo(sSrc, node);
                    if (info) registerMedia(info, null);
                }
            });
        });
        for (const [node, badge] of mediaBadges) {
            const src = resolveElementMediaUrl(node);
            if (!node.isConnected || !capturFoxLoaderediaMap.has(cleanUrl(src))) {
                badge.remove();
                mediaBadges.delete(node);
            }
        }
        if (before.length !== capturFoxLoaderediaMap.size || before.some(url => !capturFoxLoaderediaMap.has(url))) {
            notifyDiscovery(true);
        }
    }

    const mediaSelector = 'video,audio,source';
    const observer = new MutationObserver(records => {
        const affectsMedia = node => node.nodeType === 1 && (node.matches(mediaSelector) || node.querySelector(mediaSelector));
        if (records.some(record => record.type === 'attributes'
            ? record.target.matches(mediaSelector)
            : Array.from(record.addedNodes).some(affectsMedia) || Array.from(record.removedNodes).some(affectsMedia))) {
            scanMediaElements();
        }
    });

    function applyDetectionSettings() {
        const enabled = settings.snifferEnabled !== false && !FoxLoaderLinks.excluded(location.hostname, settings.excludedDomains);
        if (enabled !== isSnifferEnabled) {
            isSnifferEnabled = enabled;
            if (enabled) {
                observer.observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
                document.addEventListener('loadedmetadata', scanMediaElements, true);
                document.addEventListener('loadstart', scanMediaElements, true);
                document.addEventListener('emptied', scanMediaElements, true);
                scanMediaElements();
            } else {
                observer.disconnect();
                document.removeEventListener('loadedmetadata', scanMediaElements, true);
                document.removeEventListener('loadstart', scanMediaElements, true);
                document.removeEventListener('emptied', scanMediaElements, true);
                capturFoxLoaderediaMap.clear();
                for (const badge of mediaBadges.values()) badge.remove();
                mediaBadges.clear();
                notifyDiscovery(true);
            }
        }
        linkIndex.configure(settings);
    }

    let initialized = false;
    chrome.storage.onChanged.addListener((changes, area) => {
        if (area !== 'local' || !settingsKeys.some(key => key in changes)) return;
        for (const key of settingsKeys) if (key in changes) settings[key] = changes[key].newValue;
        if (initialized) applyDetectionSettings();
    });
    chrome.storage.local.get(settingsKeys, stored => {
        if (chrome.runtime.lastError) return;
        for (const key of settingsKeys) if (!(key in settings)) settings[key] = stored[key];
        initialized = true;
        applyDetectionSettings();
    });
})();
