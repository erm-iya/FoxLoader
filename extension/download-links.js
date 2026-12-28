// Shared by the isolated content script and the extension popup.
const FoxLoaderLinks = (() => {
    const extensions = new Set(`
        zip rar 7z tar gz gzip tgz bz2 tbz2 xz txz zst lz lzma cab iso img dmg vhd vhdx
        exe msi msix msp msu apk apks aab deb rpm appimage pkg bin jar xpi crx
        pdf epub mobi azw3 doc docx ppt pptx pps ppsx xls xlsx ods odt odp csv txt rtf
        mp3 m4a aac flac ogg oga opus wav wma mp4 m4v mkv webm mov avi mpeg mpg wmv flv 3gp
        jpg jpeg png gif webp avif tif tiff bmp psd ai svg raw heic ico ttf otf woff woff2
        srt vtt ass sub sql sqlite bak patch
    `.trim().split(/\s+/));
    const selector = 'a,area';
    const fileMime = /^(?:application\/(?:octet-stream|pdf|zip|gzip|x-7z-compressed|x-rar-compressed|msword|vnd\.(?:ms-|openxmlformats-)[\w.-]+)|(?:video|image|audio)\/[\w.+-]+|text\/csv)(?:;|$)/i;

    function excluded(host, domains) {
        return Array.isArray(domains) && domains.some(domain =>
            typeof domain === 'string' && domain && (host === domain || host.endsWith(`.${domain}`)));
    }

    function basename(value) {
        return (value || '').split(/[\\/]/).pop().trim().replace(/[\x00-\x1f<>:"|?*]/g, '_');
    }

    function fileType(name) {
        const ext = /\.([a-z0-9]+)$/i.exec(name)?.[1].toLowerCase();
        return extensions.has(ext) || /^(?:[rz]\d{2,3}|\d{3})$/.test(ext) ? ext : '';
    }

    function detect(anchor, domains) {
        const href = anchor.getAttribute('href')?.trim();
        if (!href || href.startsWith('#')) return null;
        let url;
        try { url = new URL(href, anchor.baseURI); } catch { return null; }
        if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || excluded(url.hostname, domains)) return null;
        // Fragments don't reach HTTP servers. Keep the original query, including its order and encoding.
        url.hash = '';
        let last = url.pathname.split('/').pop();
        try { last = decodeURIComponent(last); } catch { /* Keep malformed percent escapes literal. */ }
        const pathName = basename(last);
        if (/\.(?:m3u8|mpd|torrent)$/i.test(pathName)) return null;
        const explicit = basename(anchor.getAttribute('download'));
        const queryName = url.search && ['filename', 'file', 'download', 'name']
            .map(key => basename(url.searchParams.get(key))).find(fileType);
        const type = anchor.getAttribute('type')?.trim() || '';
        const downloadFlag = url.search && /^(?:true|1|yes)$/i.test(url.searchParams.get('download'));
        if (!anchor.hasAttribute('download') && !fileType(pathName) && !queryName && !fileMime.test(type) && !downloadFlag) return null;
        const name = explicit || (fileType(pathName) ? pathName : queryName || pathName);
        if (/\.(?:m3u8|mpd|torrent)$/i.test(name)) return null;
        return {
            url: url.href,
            file_name: name && !/^\.+$/.test(name) ? name : 'downloaded_file',
            host: url.host,
            ext: fileType(name) || fileType(pathName)
        };
    }

    function createIndex(onChange) {
        const links = new Map();
        const byAnchor = new Map();
        const pending = new Set();
        let state = 'loading';
        let domains = [];
        let base;
        let timer;
        let generation = 0;
        let scanning = false;
        let removed = false;

        function update(anchor) {
            const old = byAnchor.get(anchor);
            const next = anchor.isConnected ? detect(anchor, domains) : null;
            if (old?.url === next?.url && old?.file_name === next?.file_name) return false;
            if (old) {
                const group = links.get(old.url);
                group.delete(anchor);
                if (!group.size) links.delete(old.url);
                byAnchor.delete(anchor);
            }
            if (next) {
                byAnchor.set(anchor, next);
                if (!links.has(next.url)) links.set(next.url, new Map());
                links.get(next.url).set(anchor, next);
            }
            return true;
        }

        function* changedAnchors(batch, prune) {
            if (prune) {
                // A detached subtree can be emptied before the deferred scan starts.
                for (const anchor of byAnchor.keys()) if (!anchor.isConnected) yield anchor;
            }
            for (const root of batch) {
                if (!root.isConnected) continue;
                if (root.matches(selector)) yield root;
                if (root.childElementCount) yield* root.querySelectorAll(selector);
            }
        }

        async function scan() {
            timer = null;
            scanning = true;
            const current = generation;
            let changed = state === 'loading';
            let deadline = performance.now() + 8;
            const anchors = changedAnchors(Array.from(pending), removed);
            removed = false;
            pending.clear();
            for (const anchor of anchors) {
                changed = update(anchor) || changed;
                if (performance.now() >= deadline) {
                    if (globalThis.scheduler?.yield) await scheduler.yield();
                    else await new Promise(resolve => setTimeout(resolve, 0));
                    if (current !== generation) return;
                    deadline = performance.now() + 8;
                }
            }
            scanning = false;
            state = 'ready';
            if (changed) onChange();
            if (pending.size || removed) schedule();
        }

        function schedule() {
            if (!timer && !scanning) timer = setTimeout(scan, 80);
        }

        function baseWithoutHash() {
            return String(document.baseURI || '').split('#')[0];
        }

        const observer = new MutationObserver(records => {
            if (base !== baseWithoutHash()) return rebuild();
            for (const record of records) {
                if (record.type === 'attributes') {
                    if (record.target.matches(selector)) pending.add(record.target);
                } else {
                    for (const node of record.addedNodes) if (node.nodeType === 1) pending.add(node);
                    for (const node of record.removedNodes) if (node.nodeType === 1) removed = true;
                }
            }
            if (pending.size || removed) schedule();
        });

        function rebuild() {
            generation++;
            observer.disconnect();
            clearTimeout(timer);
            timer = null;
            scanning = false;
            removed = false;
            links.clear();
            byAnchor.clear();
            pending.clear();
            base = baseWithoutHash();
            if (state === 'loading' || state === 'ready') {
                state = 'loading';
                observer.observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['href', 'download', 'type'] });
                pending.add(document.documentElement);
                schedule();
            }
            onChange();
        }

        function configure(settings) {
            domains = settings.excludedDomains || [];
            if (!['http:', 'https:'].includes(location.protocol)) state = 'unavailable';
            else if (settings.linkDetectionEnabled === false) state = 'disabled';
            else state = excluded(location.hostname, domains) ? 'excluded' : 'loading';
            rebuild();
        }

        function page(query = '', requested = 0) {
            checkBase();
            const search = query.trim().toLowerCase();
            const matches = [];
            const limit = 20;
            for (const group of links.values()) {
                const link = group.values().next().value;
                if (!search || `${link.file_name} ${link.host}`.toLowerCase().includes(search)) matches.push(link);
            }
            const pages = Math.ceil(matches.length / limit);
            const index = Math.max(0, Math.min(requested, pages - 1));
            return { state, total: links.size, index, pages, items: matches.slice(index * limit, (index + 1) * limit) };
        }

        function resolve(url, fileName) {
            checkBase();
            for (const anchor of links.get(url)?.keys() || []) {
                const link = anchor.isConnected && detect(anchor, domains);
                if (link?.url === url && link.file_name === fileName) return link;
            }
            return null;
        }

        function checkBase() {
            if (base && base !== baseWithoutHash()) rebuild();
        }
        window.navigation?.addEventListener('currententrychange', checkBase);
        window.addEventListener('popstate', checkBase);
        window.addEventListener('pageshow', event => { if (event.persisted) rebuild(); });
        return { configure, page, resolve, get count() { return links.size; }, has: url => links.has(url) };
    }

    return { createIndex, excluded };
})();
