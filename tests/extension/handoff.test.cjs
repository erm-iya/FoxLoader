// Extension P2 tests covering E01, E04, E05, E06, E11, and E13 (Chromium + Firefox manifests).
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const repoRoot = path.resolve(__dirname, '../..');
const extRoot = path.join(repoRoot, 'extension');

function loadBackgroundHarness({ fetchImpl, nativeImpl, storageSeed = {} }) {
    const events = [];
    const store = { ...storageSeed };
    const listeners = {
        onInstalled: [],
        onClicked: [],
        onMessage: [],
        onDownloadCreated: [],
        onStorageChanged: []
    };

    const chrome = {
        storage: {
            local: {
                get: (keys, cb) => {
                    const out = {};
                    const arr = Array.isArray(keys) ? keys : (keys ? [keys] : Object.keys(store));
                    for (const k of arr) if (k in store) out[k] = store[k];
                    if (cb) cb(out);
                    return Promise.resolve(out);
                },
                set: (obj) => { Object.assign(store, obj); return Promise.resolve(); },
                remove: (key) => { delete store[key]; return Promise.resolve(); }
            },
            onChanged: { addListener: fn => listeners.onStorageChanged.push(fn) }
        },
        runtime: {
            lastError: null,
            getURL: p => `chrome-extension://testext/${p}`,
            onInstalled: { addListener: fn => listeners.onInstalled.push(fn) },
            onMessage: { addListener: fn => listeners.onMessage.push(fn) },
            sendNativeMessage: (host, payload, cb) => {
                events.push(['native', payload.action]);
                nativeImpl(payload, (resp, err) => {
                    chrome.runtime.lastError = err ? { message: err } : null;
                    cb(resp);
                    chrome.runtime.lastError = null;
                });
            }
        },
        contextMenus: {
            create: () => {},
            onClicked: { addListener: fn => listeners.onClicked.push(fn) }
        },
        downloads: {
            cancel: async id => { events.push(['cancel', id]); },
            erase: async q => { events.push(['erase', q.id]); },
            onCreated: { addListener: fn => listeners.onDownloadCreated.push(fn) }
        },
        notifications: {
            create: opts => { events.push(['notify', opts.title, opts.message]); }
        },
        action: {
            setBadgeText: async () => {},
            setBadgeBackgroundColor: async () => {}
        },
        tabs: {
            query: async () => [],
            sendMessage: async () => null
        }
    };

    const sandbox = {
        chrome,
        URL,
        AbortSignal,
        console,
        fetch: async (url, opts) => {
            events.push(['fetch', new URL(url).pathname]);
            return fetchImpl(url, opts);
        }
    };
    const code = fs.readFileSync(path.join(extRoot, 'background.js'), 'utf8');
    vm.runInNewContext(code, sandbox, { filename: 'background.js' });
    return { events, store, listeners, chrome };
}

test('E01: offline core and missing native host NEVER cancel or erase browser download', async () => {
    const h = loadBackgroundHarness({
        fetchImpl: async () => { throw new Error('ECONNREFUSED'); },
        nativeImpl: (_payload, cb) => cb(undefined, 'Native host not found'),
        storageSeed: { interceptEnabled: true, excludedDomains: [] }
    });

    await h.listeners.onDownloadCreated[0]({
        id: 77,
        url: 'https://cdn.example.test/archive.zip',
        referrer: 'https://example.test/page',
        filename: 'C:\\Users\\demo\\Downloads\\archive.zip'
    });

    assert.equal(h.events.some(e => e[0] === 'cancel'), false, 'E01: must not cancel browser download when delivery failed');
    assert.equal(h.events.some(e => e[0] === 'erase'), false, 'E01: must not erase browser download when delivery failed');
});

test('E01 & E11: confirmed receipt cancels browser download AFTER delivery and strips Windows path prefix', async () => {
    let sentBody = null;
    const h = loadBackgroundHarness({
        fetchImpl: async (url, opts) => {
            if (url.endsWith('/add_interactive')) {
                sentBody = JSON.parse(opts.body);
                return { ok: true, status: 200, text: async () => 'OK' };
            }
            return { ok: false, status: 404, json: async () => ({}) };
        },
        nativeImpl: (_p, cb) => cb({ status: 'ok' }),
        storageSeed: { interceptEnabled: true, excludedDomains: [] }
    });

    await h.listeners.onDownloadCreated[0]({
        id: 88,
        url: 'https://cdn.example.test/file.zip',
        referrer: 'https://site.test/dl',
        filename: 'C:\\Users\\Ermiya\\Downloads\\file.zip'
    });

    const fetchIdx = h.events.findIndex(e => e[0] === 'fetch' && e[1] === '/add_interactive');
    const cancelIdx = h.events.findIndex(e => e[0] === 'cancel');
    assert.ok(fetchIdx >= 0 && cancelIdx > fetchIdx, 'E01: cancel must happen ONLY after confirmed delivery');
    assert.equal(sentBody.file_name, 'file.zip', 'E11: Windows path must be stripped to basename');
});

test('E06: exact domain/subdomain exclusion ignores notexample.test and checks referrer too', async () => {
    let delivered = 0;
    const h = loadBackgroundHarness({
        fetchImpl: async url => {
            if (url.endsWith('/add_interactive')) {
                delivered++;
                return { ok: true, status: 200, text: async () => 'OK' };
            }
            return { ok: true, status: 200, json: async () => ({ file_types: '', whitelist_domains: '' }) };
        },
        nativeImpl: (_p, cb) => cb({ status: 'ok' }),
        storageSeed: { interceptEnabled: true, excludedDomains: ['example.test'] }
    });

    // Excluded source referrer with different CDN destination -> must be skipped.
    await h.listeners.onDownloadCreated[0]({
        id: 1,
        url: 'https://cdn.other.test/a.zip',
        referrer: 'https://sub.example.test/downloads',
        filename: 'a.zip'
    });
    assert.equal(delivered, 0, 'E06: excluded referrer must suppress interception');

    // Lookalike domain `notexample.test` -> must NOT match `example.test`.
    await h.listeners.onDownloadCreated[0]({
        id: 2,
        url: 'https://notexample.test/b.zip',
        referrer: 'https://notexample.test/page',
        filename: 'b.zip'
    });
    assert.equal(delivered, 1, 'E06: notexample.test must NOT be excluded by example.test');
});

test('E04 & E05: batch interactive retains links on HTTP 422/offline and reports success:false', async () => {
    const h = loadBackgroundHarness({
        fetchImpl: async () => ({ ok: false, status: 422, text: async () => 'invalid' }),
        nativeImpl: (_p, cb) => cb(undefined, 'offline')
    });

    const resp = await new Promise(resolve => {
        h.listeners.onMessage[0]({
            action: 'batch_interactive_ready',
            page_url: 'https://example.test/',
            page_title: 'Test',
            links: [{ url: 'https://example.test/a.zip', file_name: 'a.zip', file_type: 'zip', link_text: 'A' }]
        }, {}, resolve);
    });

    assert.equal(resp.success, false, 'E04/E05: HTTP 422 must return success:false');
    assert.ok(h.store.pendingBatchInteractive, 'E04: rejected batch must be retained for retry');
});

test('E13: Chromium and Firefox MV3 manifests stay in version and permission parity', () => {
    const chromeM = JSON.parse(fs.readFileSync(path.join(extRoot, 'manifest.json'), 'utf8'));
    const firefoxM = JSON.parse(fs.readFileSync(path.join(extRoot, 'manifest.firefox.json'), 'utf8'));
    assert.equal(chromeM.background.service_worker, 'background.js');
    assert.equal(chromeM.background.scripts, undefined, 'Chromium manifest must not include background.scripts');
    assert.deepEqual(firefoxM.background.scripts, ['background.js']);
    assert.equal(firefoxM.background.service_worker, undefined);
    assert.equal(chromeM.version, firefoxM.version);
    assert.deepEqual(chromeM.permissions, firefoxM.permissions);
    assert.deepEqual(chromeM.icons, firefoxM.icons);
});

test('L1 Send button: resolves multi-window tab via tabs.get, sends Bearer+API-Key, and falls back to Native Messaging when offline', async () => {
    let seenHeaders = null;
    let shouldFailFetch = false;
    const h = loadBackgroundHarness({
        fetchImpl: async (_url, opts) => {
            seenHeaders = opts.headers;
            if (shouldFailFetch) throw new Error('ECONNREFUSED');
            return { ok: true, status: 200, text: async () => 'OK' };
        },
        nativeImpl: (payload, cb) => {
            if (payload.action === 'add_interactive') cb({ status: 'ok' });
            else cb(undefined, 'unsupported');
        },
        storageSeed: { corePort: 2764, apiKey: 'secret-token' }
    });

    // Simulate multi-window MV3 where currentWindow query returns a DIFFERENT tab (99),
    // while tabs.get(42) confirms the popup's active tab.
    h.chrome.tabs.query = async () => [{ id: 99, active: true }];
    h.chrome.tabs.get = async id => (id === 42 ? { id: 42, active: true } : null);
    h.chrome.tabs.sendMessage = async (id, msg) => {
        if (id === 42 && msg.action === 'resolve_download_link') {
            return { url: msg.url, file_name: msg.file_name };
        }
        return null;
    };

    const reply1 = await new Promise(resolve => {
        h.listeners.onMessage[0]({
            action: 'review_download_link',
            tabId: 42,
            url: 'https://dl2.soft98.ir/soft/m/Microsoft.Edge.109.0.1518.140.x86.zip',
            file_name: 'Microsoft.Edge.109.0.1518.140.x86.zip'
        }, { url: 'chrome-extension://testext/popup/popup.html?v=1' }, resolve);
    });
    assert.equal(reply1.state, 'sent');
    assert.equal(seenHeaders['X-API-Key'], 'secret-token');
    assert.equal(seenHeaders['Authorization'], 'Bearer secret-token');

    // Offline HTTP fetch falls back cleanly to Native Messaging.
    shouldFailFetch = true;
    const reply2 = await new Promise(resolve => {
        h.listeners.onMessage[0]({
            action: 'review_download_link',
            tabId: 42,
            url: 'https://dl2.soft98.ir/soft/c/CrystalDiskMark.9.0.4.rar',
            file_name: 'CrystalDiskMark.9.0.4.rar'
        }, { url: 'chrome-extension://testext/popup/popup.html' }, resolve);
    });
    assert.equal(reply2.state, 'sent');
    assert.ok(h.events.some(e => e[0] === 'native' && e[1] === 'add_interactive'));
});
