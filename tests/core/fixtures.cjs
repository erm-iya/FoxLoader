const assert = require('node:assert/strict');
const { spawn, execFileSync } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');

const reference = Buffer.from(Array.from({ length: 65536 }, (_, i) => 1 + i % 251));
const alternate = Buffer.from(reference.map(byte => 256 - byte));
const local = '127.0.0.1';

async function until(read, ready, label, timeout = 6000) {
    const end = performance.now() + timeout;
    do {
        const value = await read();
        if (ready(value)) return value;
        await delay(25);
    } while (performance.now() < end);
    throw new Error(`Fixture timed out: ${label}`);
}

// Each URL owns its request budget, so a broken retry loop cannot fill the disk.
async function source() {
    const routes = new Map();
    const errors = [];
    const server = http.createServer((req, res) => {
        const route = routes.get(req.url);
        if (!route || route.calls.length >= route.limit) {
            if (errors.length === 0) errors.push(`Unexpected request or exhausted budget: ${req.url}`);
            res.writeHead(503).end();
            return;
        }
        const { mode, bytes } = route;
        const head = req.method === 'HEAD';
        const range = req.headers.range;
        const call = { method: req.method, range, ua: req.headers['user-agent'], time: performance.now() };
        route.calls.push(call);
        const send = (status, headers = {}, data) => {
            call.status = status;
            res.writeHead(status, { Connection: 'close', ...route.extraHeaders, ...headers });
            if (head || !data) return res.end();
            if (mode === 'disconnect') return res.end(data.subarray(0, 512));
            if (mode !== 'hold') return res.end(data);
            res.write(data.subarray(0, 512));
            route.pending.push(() => res.end(data.subarray(512)));
        };
        if (mode === 'missing') return send(404);
        if (mode === 'fallback' && head) return send(405);
        if (mode === 'busy' && !head) return send(503);
        const supportsRange = !['stream', 'unknown'].includes(mode);
        const headers = { ETag: route.etag, 'Last-Modified': route.modified };
        if (supportsRange) headers['Accept-Ranges'] = 'bytes';
        if (mode !== 'unknown') headers['Content-Length'] = bytes.length;
        if (head) return send(200, headers);
        if (++route.gets > route.maxBodies) return send(416, { 'Content-Range': `bytes */${bytes.length}` });
        if (!supportsRange || !range || mode === 'ignore') return send(200, headers, bytes);
        const match = /^bytes=(\d+)-(\d*)$/.exec(range);
        if (!match || +match[1] >= bytes.length || (match[2] && +match[2] < +match[1])) {
            return send(416, { 'Content-Range': `bytes */${bytes.length}` });
        }
        const start = +match[1];
        const end = Math.min(match[2] ? +match[2] : bytes.length - 1, bytes.length - 1);
        const data = bytes.subarray(start, end + (mode === 'short' ? 0 : 1));
        headers['Content-Range'] = `bytes ${start}-${end}/${bytes.length}`;
        headers['Content-Length'] = data.length;
        return send(206, headers, data);
    });
    server.listen(0, local);
    await once(server, 'listening');
    const base = `http://${local}:${server.address().port}`;
    return {
        route(mode = 'range', bytes = reference, maxBodies = 8, extraHeaders = {}) {
            const key = `/fixture-${routes.size}.bin`;
            const entry = {
                url: base + key, mode, bytes, maxBodies, calls: [], gets: 0, limit: maxBodies + 8,
                etag: '"v1"', modified: 'Mon, 01 Jan 2024 00:00:00 GMT', pending: [], extraHeaders,
                release() { for (const finish of this.pending.splice(0)) finish(); },
                change() {
                    this.bytes = alternate.subarray(0, 32768);
                    this.etag = '"v2"';
                    this.modified = 'Tue, 02 Jan 2024 00:00:00 GMT';
                }
            };
            routes.set(key, entry);
            return entry;
        },
        async close() {
            const closed = once(server, 'close');
            server.close();
            server.closeAllConnections();
            await closed;
            assert.deepEqual(errors, [], 'HTTP fixture request budget');
        }
    };
}

const executable = process.env.FOXLOADER_TEST_CORE;
function verifyHarness() {
    assert.ok(executable && path.isAbsolute(executable), 'Set FOXLOADER_TEST_CORE to the isolated test build');
    const version = execFileSync(executable, ['--version'], { encoding: 'utf8', timeout: 5000 });
    assert.match(version, /^FoxLoader isolated test harness\r?$/m, 'Refusing a production core');
}

async function sandbox(run, { capacity = 0, engine = {}, speed = 0, power = 'None', network = {}, perHost = [], childTimeoutMs = 30000 } = {}) {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'foxloader-'));
    const profile = path.join(root, '.FoxLoader');
    const work = path.join(root, 'work');
    const out = path.join(root, 'files');
    const db = path.join(profile, 'database.json');
    const settings = path.join(profile, 'settings.json');
    const env = { ...process.env, USERPROFILE: root, HOME: root, APPDATA: root, LOCALAPPDATA: root,
        TEMP: root, TMP: root, NO_PROXY: '*', TOKIO_WORKER_THREADS: '2' };
    let child, exited, server, base;
    let trace = '';
    async function stop() {
        if (!child) return;
        const wasAlive = child.exitCode === null && !child.signalCode;
        if (wasAlive) child.kill();
        await exited;
        child = undefined;
        assert.ok(wasAlive, `Core exited prematurely: ${trace}`);
        assert.doesNotMatch(trace, /panicked at|thread .* panicked/);
    }
    function launch(args) {
        assert.ok(!child, 'One child per sandbox');
        trace = '';
        child = spawn(executable, args, { env, cwd: work, windowsHide: true, timeout: childTimeoutMs });
        exited = once(child, 'close');
        for (const output of [child.stdout, child.stderr]) {
            output.setEncoding('utf8');
            output.on('data', text => { trace = (trace + text).slice(-16384); });
        }
    }
    async function request(endpoint, payload) {
        assert.ok(child && child.exitCode === null && base, 'Test core is not running');
        return fetch(base + endpoint, {
            method: payload === undefined ? 'GET' : 'POST', redirect: 'error',
            headers: { 'Content-Type': 'application/json', Connection: 'close' },
            body: JSON.stringify(payload), signal: AbortSignal.timeout(3000)
        });
    }
    async function api(endpoint, payload) {
        const response = await request(endpoint, payload);
        const text = await response.text();
        assert.equal(response.status, 200, `${endpoint}: ${response.status} ${text}`);
        return text === 'OK' ? text : JSON.parse(text);
    }
    async function start() {
        launch([]);
        const match = await until(() => {
            assert.equal(child.exitCode, null, trace);
            return trace.match(/FoxLoader Server running on (http:\/\/127\.0\.0\.1:(\d+))\r?\n/);
        }, Boolean, 'core listener');
        base = match[1];
        const actual = await api('/settings');
        assert.equal(actual.port, +match[2]);
        assert.equal(actual.engine.default_save_path, out, 'wrong test profile');
        assert.equal(actual.queues[0].max_concurrent, capacity);
    }
    async function mcp(calls) {
        launch(['--mcp']);
        child.stdin.end(calls.map(({ name, args }, index) => JSON.stringify({
            jsonrpc: '2.0', id: index + 1, method: 'tools/call', params: { name, arguments: args || {} }
        }) + '\n').join(''));
        const [code] = await exited;
        child = undefined;
        assert.equal(code, 0, trace);
        assert.doesNotMatch(trace, /panicked at/);
        const replies = trace.split(/\r?\n/).filter(line => line.startsWith('{')).map(line => JSON.parse(line));
        assert.deepEqual(replies.map(reply => reply.id), calls.map((_, i) => i + 1));
        return replies.map(reply => reply.result.content[0].text);
    }
    async function add(route, name, immediate = true) {
        const { id } = await api('/add', { url: route.url, file_name: name, save_path: out,
            start_immediately: immediate, queue: 'main' });
        assert.ok(Number.isSafeInteger(id) && id > 0);
        return id;
    }
    async function job(id, predicate = row => row.status_text === 'Completed') {
        return until(async () => (await api('/status')).find(row => row.id === id),
            row => row && predicate(row), `job ${id}: ${predicate}`);
    }
    const file = name => path.join(out, name);
    try {
        verifyHarness();
        for (const dir of [profile, work, out]) fs.mkdirSync(dir);
        fs.writeFileSync(path.join(root, '.foxloader-test'), 'isolated');
        fs.writeFileSync(settings, JSON.stringify({ port: 0, engine: {
            default_save_path: out, incomplete_extension: true, default_threads: 2, dynamic_parts: false,
            min_part_size: 1024, use_server_last_modified: true, auto_retry_count: 0,
            auto_retry_interval_secs: 1, ignore_ssl_certificates: false, custom_user_agent: 'FoxLoaderFixture',
            track_deleted_files: true, delete_file_on_cancel: false, ...engine
        }, speed_limiter: { enabled: speed > 0, global_speed_limit: speed },
        network: { proxy_mode: 'Direct', proxy_type: 'HTTP', proxy_host: '', proxy_port: 8080, dns_mode: 'System', doh_provider: 'Cloudflare', ...network },
        per_host_settings: perHost,
        queues: [{
            id: 'main', name: 'Main Queue', max_concurrent: capacity, stop_on_empty: false,
            scheduler_enabled: false, active_days: [], power_action_on_finish: power
        }] }));
        server = await source();
        return await run({ route: server.route, start, stop, file, db, settings, out, mcp, request,
            api, job, add, log: () => trace, port: () => Number(new URL(base).port) });
    } finally {
        try { await stop(); } finally {
            try { await server?.close(); } finally {
                fs.rmSync(root, { recursive: true, maxRetries: 5, retryDelay: 100 });
            }
        }
    }
}

module.exports = { alternate, reference, sandbox, source, until };
