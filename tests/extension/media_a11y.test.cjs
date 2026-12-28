// Extension P3 tests covering E07 (media retargeting), E08 (sniffer gating), E09 (live status), and E10 (a11y + RTL).
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const { JSDOM } = require('jsdom');

const extRoot = path.resolve(__dirname, '../../extension');

function createChromeMock(initial = {}) {
    const store = { ...initial };
    const storageListeners = [];
    const messageListeners = [];
    const sentMessages = [];
    return {
        store,
        sentMessages,
        storageListeners,
        messageListeners,
        chrome: {
            runtime: {
                id: 'test-ext-id',
                lastError: null,
                getURL: (p) => `chrome-extension://test-ext-id/${p}`,
                sendMessage: (msg) => {
                    sentMessages.push(msg);
                    return Promise.resolve({ ok: true });
                },
                onMessage: { addListener: fn => messageListeners.push(fn) }
            },
            storage: {
                local: {
                    get: (keys, cb) => {
                        const out = {};
                        const arr = Array.isArray(keys) ? keys : Object.keys(store);
                        for (const k of arr) if (k in store) out[k] = store[k];
                        if (cb) setImmediate(() => cb(out));
                        return Promise.resolve(out);
                    },
                    set: (obj) => {
                        const changes = {};
                        for (const [k, v] of Object.entries(obj)) {
                            changes[k] = { oldValue: store[k], newValue: v };
                            store[k] = v;
                        }
                        for (const fn of storageListeners) fn(changes, 'local');
                        return Promise.resolve();
                    }
                },
                onChanged: { addListener: fn => storageListeners.push(fn) }
            },
            tabs: {
                query: async () => [{ id: 1, url: 'https://example.test/page' }],
                sendMessage: async () => ({ media: [], items: [], total: 0, page: 0, pages: 1, enabled: true })
            }
        }
    };
}

function loadSniffer(html, storageSeed = {}) {
    const dom = new JSDOM(html, { url: 'https://example.test/watch' });
    const mock = createChromeMock(storageSeed);
    const sandbox = {
        window: dom.window,
        document: dom.window.document,
        location: dom.window.location,
        MutationObserver: dom.window.MutationObserver,
        Node: dom.window.Node,
        URL,
        chrome: mock.chrome,
        console,
        performance: { now: () => Date.now() },
        setTimeout,
        clearTimeout
    };
    const linksCode = fs.readFileSync(path.join(extRoot, 'download-links.js'), 'utf8');
    const snifferCode = fs.readFileSync(path.join(extRoot, 'sniffer.js'), 'utf8');
    vm.runInNewContext(linksCode, sandbox, { filename: 'download-links.js' });
    vm.runInNewContext(snifferCode, sandbox, { filename: 'sniffer.js' });
    return { dom, mock };
}

const flush = () => new Promise(r => setTimeout(r, 25));

test('E07: floating badge tracks live src retargeting (a.mp4 -> b.mp4) and clears stale entries', async () => {
    const { dom, mock } = loadSniffer(
        '<!doctype html><html><head><title>Clip</title></head><body><div id="wrap"><video id="v" src="https://cdn.example.test/a.mp4"></video></div></body></html>',
        { snifferEnabled: true, excludedDomains: [] }
    );
    await flush();

    let badge = dom.window.document.querySelector('.FoxLoader-floating-badge');
    assert.ok(badge, 'Badge must be injected for initial video src');
    assert.equal(badge.tagName, 'BUTTON', 'Badge must be a keyboard-accessible button');
    assert.match(badge.getAttribute('aria-label') || '', /Download/i);

    const video = dom.window.document.getElementById('v');
    video.setAttribute('src', 'https://cdn.example.test/b.webm');
    await flush();

    badge = dom.window.document.querySelector('.FoxLoader-floating-badge');
    assert.ok(badge, 'Badge must persist after src retargeting');
    assert.match(badge.textContent, /WEBM/, 'Badge label must update from MP4 to WEBM');

    badge.click();
    const dlMsg = mock.sentMessages.find(m => m.action === 'download_media');
    assert.ok(dlMsg, 'Clicking badge must dispatch download_media');
    assert.equal(dlMsg.url, 'https://cdn.example.test/b.webm', 'Badge click must send live URL, not stale a.mp4');

    let captured = null;
    mock.messageListeners[0]({ action: 'get_captured_media' }, {}, res => { captured = res; });
    assert.equal(captured.media.length, 1);
    assert.equal(captured.media[0].url, 'https://cdn.example.test/b.webm');
});

test('E08: snifferEnabled=false suppresses badges on load and toggling off->on cleans/restores cleanly', async () => {
    const { dom, mock } = loadSniffer(
        '<!doctype html><html><body><div><video src="https://cdn.example.test/x.mp4"></video></div></body></html>',
        { snifferEnabled: false, excludedDomains: [] }
    );
    await flush();
    assert.equal(dom.window.document.querySelector('.FoxLoader-floating-badge'), null, 'No badge when snifferEnabled=false');

    await mock.chrome.storage.local.set({ snifferEnabled: true });
    await flush();
    assert.ok(dom.window.document.querySelector('.FoxLoader-floating-badge'), 'Badge must appear when re-enabled');

    await mock.chrome.storage.local.set({ snifferEnabled: false });
    await flush();
    assert.equal(dom.window.document.querySelector('.FoxLoader-floating-badge'), null, 'Badge must be removed when disabled again');
});

test('E09 & E10: popup classifies active states, escapes media XSS, updates lang/dir, and keeps accessible structure', async () => {
    const popupHtml = fs.readFileSync(path.join(extRoot, 'popup/popup.html'), 'utf8');
    const popupCss = fs.readFileSync(path.join(extRoot, 'popup/popup.css'), 'utf8');
    assert.ok(popupHtml.includes('<main'), 'Popup must expose <main> landmark');
    assert.ok(popupHtml.includes('<header'), 'Popup must expose <header> landmark');
    assert.ok(popupHtml.includes('aria-labelledby="apiKeyLabel"'), 'API key input must have accessible label');
    assert.ok(popupHtml.includes('id="openOptionsLink"') && popupHtml.includes('<button type="button" id="openOptionsLink"'), 'Options control must be a native button');
    assert.ok(!/button\s*\{[^}]*outline\s*:\s*none/i.test(popupCss), 'popup.css must not globally strip button outline');
    assert.ok(popupCss.includes(':focus-visible'), 'popup.css must provide visible focus styles');

    const dom = new JSDOM(popupHtml, { url: 'chrome-extension://test/popup/popup.html' });
    const mock = createChromeMock({ extensionLang: 'en', interceptEnabled: true, snifferEnabled: true, excludedDomains: [] });
    mock.chrome.tabs.sendMessage = async (_tabId, msg) => {
        if (msg.action === 'get_captured_media') {
            return { media: [{ url: 'https://cdn.test/v.mp4', title: '<img src=x onerror=alert(1)>', ext: 'mp4' }] };
        }
        return { items: [], total: 0, page: 0, pages: 1, enabled: true };
    };

    const sandbox = {
        window: dom.window,
        document: dom.window.document,
        URL,
        AbortSignal,
        chrome: mock.chrome,
        console,
        performance: { now: () => Date.now() },
        setTimeout,
        clearTimeout,
        fetch: async (url) => {
            if (String(url).includes('link-labels.json')) {
                const labels = JSON.parse(fs.readFileSync(path.join(extRoot, 'popup/link-labels.json'), 'utf8'));
                return { ok: true, status: 200, json: async () => labels };
            }
            if (String(url).endsWith('/status')) {
                return {
                    ok: true,
                    status: 200,
                    json: async () => ([
                        { id: 1, status_text: 'Downloading (4 threads)' },
                        { id: 2, status_text: 'Starting...' },
                        { id: 3, status_text: 'Resuming...' },
                        { id: 4, status_text: 'Paused' }
                    ])
                };
            }
            return { ok: true, status: 200, json: async () => ({}) };
        }
    };

    const dlLinksCode = fs.readFileSync(path.join(extRoot, 'download-links.js'), 'utf8');
    const linksCode = fs.readFileSync(path.join(extRoot, 'popup/links.js'), 'utf8');
    const popupCode = fs.readFileSync(path.join(extRoot, 'popup/popup.js'), 'utf8');
    vm.runInNewContext(dlLinksCode, sandbox, { filename: 'download-links.js' });
    vm.runInNewContext(linksCode, sandbox, { filename: 'links.js' });
    vm.runInNewContext(popupCode, sandbox, { filename: 'popup.js' });

    dom.window.document.dispatchEvent(new dom.window.Event('DOMContentLoaded'));
    await flush();

    assert.match(dom.window.document.getElementById('statsTitle').textContent, /3 active downloads/, 'E09: Downloading + Starting + Resuming must all count as active');
    assert.equal(dom.window.document.querySelector('#mediaList img'), null, 'E10/XSS: malicious media title must be escaped');

    // Switch to Persian and Kurdish, verify html[lang], dir, and re-translated stats without refetch.
    dom.window.document.querySelector('.lang-btn[data-lang="fa"]').click();
    await flush();
    assert.equal(dom.window.document.documentElement.lang, 'fa');
    assert.equal(dom.window.document.querySelector('.FoxLoader-container').getAttribute('dir'), 'rtl');
    assert.match(dom.window.document.getElementById('statsTitle').textContent, /3 دانلود فعال/);

    dom.window.document.querySelector('.lang-btn[data-lang="ku"]').click();
    await flush();
    assert.equal(dom.window.document.documentElement.lang, 'ckb');
    assert.equal(dom.window.document.querySelector('.FoxLoader-container').getAttribute('dir'), 'rtl');
    assert.match(dom.window.document.getElementById('statsTitle').textContent, /3 داونلۆدی چالاک/);
});

test('E12: sniffer distinguishes HLS/DASH stream manifests from files and removes dead in-page Grabber modal', async () => {
    const snifferSrc = fs.readFileSync(path.join(extRoot, 'sniffer.js'), 'utf8');
    assert.equal(snifferSrc.includes('openBatchGrabberModal'), false, 'E12: dead openBatchGrabberModal code must be removed');

    const { dom, mock } = loadSniffer(
        '<!doctype html><html><head><title>Lecture</title></head><body><div><video id="v" src="https://cdn.example.test/live/index.m3u8"></video></div><a href="/files/notes.pdf">Notes</a></body></html>',
        { snifferEnabled: true, excludedDomains: [] }
    );
    await flush();

    const badge = dom.window.document.querySelector('.FoxLoader-floating-badge');
    assert.ok(badge);
    assert.match(badge.textContent, /Download Stream \(HLS\)/, 'E12: .m3u8 badge must label HLS stream distinctly');

    let captured = null;
    mock.messageListeners[0]({ action: 'get_captured_media' }, {}, res => { captured = res; });
    assert.equal(captured.media[0].kind, 'stream');
    assert.equal(captured.media[0].streamType, 'HLS');

    // Unified Grabber routes page links directly to desktop via batch_interactive_ready.
    let grabResp = null;
    mock.messageListeners[0]({ action: 'collect_all_links_for_FoxLoader' }, {}, res => { grabResp = res; });
    assert.equal(grabResp.success, true);
    assert.ok(mock.sentMessages.some(m => m.action === 'batch_interactive_ready'));
});
