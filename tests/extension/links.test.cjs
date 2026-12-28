const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { setTimeout: delay } = require('node:timers/promises');
const { JSDOM } = require('jsdom');

const read = file => fs.readFileSync(path.resolve(__dirname, '../../extension', file), 'utf8');
const manifest = JSON.parse(read('manifest.json'));
const extensionUrl = file => `chrome-extension://test/${file}`;

function event() {
    const listeners = [];
    return {
        addListener: fn => listeners.push(fn),
        emit: (...args) => listeners.forEach(fn => fn(...args)),
        message(msg, sender) {
            return new Promise(resolve => {
                for (const fn of listeners) if (fn(msg, sender, resolve) === true) return;
                resolve(undefined);
            });
        }
    };
}

async function until(check) {
    for (let i = 0; i < 150; i++) {
        if (await check()) return;
        await delay(15);
    }
    assert.fail(`Timeout: ${check}`);
}

function setup(t, html, config = {}, url = 'https://example.test/home/') {
    const dom = new JSDOM(html, { url, runScripts: 'outside-only' });
    const tab = { id: 8, url };
    const messages = [], requests = [], badges = [];
    const content = event(), background = event(), popup = event();
    const state = { status: 200, tab };
    const storage = {
        onChanged: event(),
        local: {
            async get(keys, cb) {
                const values = Object.fromEntries(keys.filter(k => k in config).map(k => [k, config[k]]));
                if (cb) cb(values);
                return values;
            },
            async set(update) {
                Object.assign(config, update);
                storage.onChanged.emit(Object.fromEntries(Object.entries(update).map(([k, newValue]) => [k, { newValue }])), 'local');
            }
        }
    };
    const tabs = {
        async query() { return [state.tab]; },
        async sendMessage(id, msg) {
            if (state.restricted || id !== tab.id) throw new Error('No receiving end');
            return content.message(msg, {});
        }
    };
    const worker = {
        chrome: { storage, tabs, runtime: { onMessage: background, onInstalled: event(), getURL: extensionUrl },
            contextMenus: { onClicked: event() }, downloads: { onCreated: event() },
            action: { async setBadgeText(data) { badges.push(data); }, async setBadgeBackgroundColor() {} } },
        AbortSignal, URL,
        async fetch(url, options) {
            requests.push({ url, payload: JSON.parse(options.body), headers: options.headers });
            if (state.status === 0) throw new Error('offline');
            return new Response('OK', { status: state.status });
        }
    };
    vm.runInNewContext(read(manifest.background.service_worker), worker);
    dom.window.chrome = { storage, runtime: { id: 'test', onMessage: content, async sendMessage(msg) {
        messages.push(msg);
        popup.emit(msg, { tab });
        return background.message(msg, { tab });
    } } };
    for (const file of manifest.content_scripts[0].js) vm.runInContext(read(file), dom.getInternalVMContext());
    const page = (query, index) => tabs.sendMessage(tab.id, { action: 'get_download_links', query, index });
    const send = link => background.message({ action: 'review_download_link', tabId: tab.id, ...link }, { url: extensionUrl('popup/popup.html') });
    t.after(() => dom.window.close());
    async function openPopup() {
        const ui = new JSDOM(read(manifest.action.default_popup), { url: extensionUrl(manifest.action.default_popup), runScripts: 'outside-only' });
        const w = ui.window;
        w.chrome = { storage, tabs, runtime: { getURL: extensionUrl, onMessage: popup, sendMessage: msg => background.message(msg, { url: w.location.href }) } };
        w.fetch = async url => url.startsWith('chrome-extension:') ? new Response(read(new URL(url).pathname.slice(1))) : Response.json([]);
        for (const script of w.document.scripts) vm.runInContext(read(new URL(script.src).pathname.slice(1)), ui.getInternalVMContext());
        t.after(() => w.close());
        await until(() => w.document.getElementById('linkFeedback').dataset.state !== undefined);
        return w.document;
    }
    return { doc: dom.window.document, page, send, state, messages, requests, badges, storage, openPopup };
}

test('Direct links, alternate names, relative URLs, duplicate fragments and distinct queries', async t => {
    const env = setup(t, `<base href="https://cdn.test/releases/">
        <a href="Build%20One.ZIP?a=2&b=1#read"></a><a href="Build%20One.ZIP?a=2&b=1#alt"></a>
        <a href="Build%20One.ZIP?a=3&b=1"></a><a href="export" download="report.pdf"></a>
        <a href="fetch?filename=setup.exe"></a><area href="track" type="audio/mpeg">
        <a href="archive.r00"></a><a href="get?download=1"></a>`);
    await until(async () => (await env.page()).state === 'ready');
    const page = await env.page();
    assert.equal(page.total, 7);
    assert.equal(page.items[0].url, 'https://cdn.test/releases/Build%20One.ZIP?a=2&b=1');
    assert.equal(page.items[0].file_name, 'Build One.ZIP');
    assert.equal(page.items[2].file_name, 'report.pdf');
    assert.equal(page.items[3].file_name, 'setup.exe');
    assert.equal(env.badges.at(-1).text, '7');
    assert.equal(env.requests.length, 0);
    assert.ok(env.messages.every(msg => Object.keys(msg).sort().join() === 'action,count,mediaChanged'));
});

test('Ignore navigation, non-HTTP URLs, manifests, unsupported torrents and generic HTML', async t => {
    const hrefs = ['/', '#test.zip', '/help.html', '/nav', 'mailto:x.pdf', 'data:text/plain,x', 'blob:https://example.test/file.zip', 'file:///a.zip', 'clip.m3u8', 'clip.mpd', 'item.torrent'];
    const env = setup(t, hrefs.map(href => `<a href="${href}">Download</a>`).join(''));
    await until(async () => (await env.page()).state === 'ready');
    assert.equal((await env.page()).total, 0);
    assert.equal(env.badges.at(-1).text, '');
});

test('Incremental add, retarget, duplicate removal, base change and deletion', async t => {
    const env = setup(t, '<div><a href="x.zip"></a><a href="x.zip"></a></div>');
    await until(async () => (await env.page()).total === 1);
    env.doc.querySelector('a').remove();
    env.doc.body.insertAdjacentHTML('beforeend', '<p><a href="y.zip"></a></p>');
    await until(async () => (await env.page()).total === 2);
    const old = (await env.page('x.zip')).items[0];
    env.doc.querySelector('a').href = '/other';
    assert.equal((await env.send(old)).state, 'stale');
    await until(async () => (await env.page()).total === 1);
    env.doc.querySelector('a').setAttribute('download', 'report.csv');
    await until(async () => (await env.page('report')).items.length === 1);
    env.doc.head.insertAdjacentHTML('beforeend', '<base href="https://files.test/">');
    await until(async () => (await env.page('files.test')).items.length === 2);
    env.doc.body.replaceChildren();
    await until(async () => !(await env.page()).total);
    assert.equal(env.requests.length, 0);
});

test('Disabled, exact site exclusions, excluded destinations, re-enable and independent sniffer', async t => {
    const env = setup(t, '<a href="a.zip"></a><a href="https://notexample.test/b.zip"></a><video src="c.mp4"></video>', { linkDetectionEnabled: false, snifferEnabled: false });
    assert.equal((await env.page()).state, 'disabled');
    await env.storage.local.set({ linkDetectionEnabled: true, excludedDomains: ['example.test'] });
    assert.equal((await env.page()).state, 'excluded');
    await env.storage.local.set({ excludedDomains: ['notexample.test'] });
    await until(async () => (await env.page()).total === 1);
    assert.equal(env.badges.at(-1).text, '1');
    await env.storage.local.set({ snifferEnabled: true });
    await until(() => env.badges.at(-1).text === '2');
    await env.storage.local.set({ linkDetectionEnabled: false });
    assert.equal(env.badges.at(-1).text, '1');
});

test('Media and links share one unique tab badge', async t => {
    const env = setup(t, '<a href="clip.mp4"></a><video src="clip.mp4"></video><a href="notes.pdf"></a>');
    await until(async () => (await env.page()).total === 2);
    assert.equal(env.badges.at(-1).text, '2');
    assert.equal(env.badges.at(-1).tabId, 8);
});

test('Popup search, language, pagination, live updates and manual review via configured port', async t => {
    const env = setup(t, Array.from({length: 21}, (_, i) => `<a href="file-${i}.zip"></a>`).join(''), { corePort: 9030 });
    const ui = await env.openPopup();
    const el = id => ui.getElementById(id);
    await until(() => el('linkList').children.length === 20);
    el('linkNext').click();
    await until(() => el('linkList').children.length === 1);
    assert.equal(el('linkPage').textContent, '2 / 2');
    ui.querySelector('[data-lang=fa]').click();
    assert.equal(ui.documentElement.lang, 'fa');
    assert.equal(ui.querySelector('.FoxLoader-container').dir, 'rtl');
    el('linkSearch').value = 'file-12';
    el('linkSearch').dispatchEvent(new ui.defaultView.Event('input'));
    await until(() => el('linkList').textContent.includes('file-12.zip'));
    assert.equal(env.requests.length, 0);
    el('linkList').querySelector('button').click();
    await until(() => el('linkFeedback').dataset.state === 'sent');
    assert.equal(env.requests.length, 1);
    assert.equal(env.requests[0].url, 'http://127.0.0.1:9030/add_interactive');
    assert.deepEqual(env.requests[0].payload, {url:'https://example.test/home/file-12.zip',file_name:'file-12.zip'});
    assert.ok(el('linkList').querySelector('button').disabled);
    env.doc.querySelector('[href="file-12.zip"]').remove();
    await until(() => el('linkFeedback').dataset.state === 'noMatches');
    el('linkToggle').click();
    await until(() => el('linkFeedback').dataset.state === 'disabled');
});

test('Failure, stale tab and offline keep the selection retryable', async t => {
    const env = setup(t, '<a href="test.pdf"></a>');
    const ui = await env.openPopup();
    const button = () => ui.querySelector('#linkList button');
    await until(button);
    for (const status of [422, 0]) {
        env.state.status = status;
        button().click();
        await until(() => ui.getElementById('linkFeedback').dataset.state === 'error');
        assert.equal(button().disabled, false);
    }
    env.state.tab = {id:9};
    button().click();
    await until(() => ui.getElementById('linkFeedback').dataset.state === 'stale');
    assert.equal(env.requests.length, 2);
});

test('A restricted tab reports unavailable without forwarding anything', async t => {
    const env = setup(t, '');
    env.state.restricted = true;
    const ui = await env.openPopup();
    await until(() => ui.getElementById('linkFeedback').dataset.state === 'unavailable');
    assert.equal(env.requests.length, 0);
});

test('A detached subtree that gets cleared cannot leave stale links', async t => {
    const env = setup(t, '<article><a href="old.zip"></a></article>');
    await until(async () => (await env.page()).total === 1);
    const article = env.doc.querySelector('article');
    article.remove();
    article.replaceChildren();
    await until(async () => (await env.page()).total === 0);
    assert.equal(env.badges.at(-1).text, '');
});

test('Large batches yield, paginate and respect a parent-domain exclusion', async t => {
    const env = setup(t, '', {}, 'https://sub.example.test/');
    env.doc.body.innerHTML = Array.from({length: 1050}, (_, i) => `<a href="/item-${i}.zip"></a>`).join('');
    await until(async () => (await env.page()).state === 'ready');
    const last = await env.page('', 999);
    assert.equal(last.total, 1050);
    assert.equal(last.items.length, 10);
    assert.equal(env.badges.at(-1).text, '999+');
    await env.storage.local.set({ excludedDomains: ['example.test'] });
    assert.equal((await env.page()).state, 'excluded');
    assert.equal(env.badges.at(-1).text, '');
});
