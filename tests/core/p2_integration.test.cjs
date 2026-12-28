// End-to-end P2 (M4) integration tests covering:
// - R09 (MCP notifications silent, status_filter, pure JSON-RPC stdout, 404 on unknown pause/resume/delete)
// - E02 (Native Messaging 4-byte length-prefixed frames, zero panic, pure stdout, delivery to live owner on ephemeral port)
// - Real SOCKS5, PAC, and DoH local loopback fixtures (R07 completion)
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { reference, sandbox } = require('./fixtures.cjs');

function encodeNativeFrame(obj) {
    const body = Buffer.from(JSON.stringify(obj), 'utf8');
    const len = Buffer.alloc(4);
    len.writeUInt32LE(body.length, 0);
    return Buffer.concat([len, body]);
}

function decodeNativeFrames(buf) {
    const frames = [];
    let offset = 0;
    while (offset + 4 <= buf.length) {
        const len = buf.readUInt32LE(offset);
        offset += 4;
        if (offset + len > buf.length) break;
        frames.push(JSON.parse(buf.subarray(offset, offset + len).toString('utf8')));
        offset += len;
    }
    return { frames, trailingBytes: buf.length - offset };
}

test('R09: MCP notifications emit no reply, status_filter works, stdout is pure JSON-RPC, and unknown IDs return errors', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference);
        await h.start();
        const doneId = await h.add(route, 'done.bin', true);
        await h.job(doneId);
        const pausedId = await h.add(route, 'paused.bin', false);

        const missingPause = await h.request('/pause', { id: 999999 });
        assert.equal(missingPause.status, 404, '/pause unknown ID must return 404');
        const missingResume = await h.request('/resume', { id: 999999 });
        assert.equal(missingResume.status, 404, '/resume unknown ID must return 404');

        const profileDir = path.dirname(h.db);
        const root = path.dirname(profileDir);
        const work = path.join(root, 'work');
        const env = { ...process.env, USERPROFILE: root, HOME: root, APPDATA: root, LOCALAPPDATA: root, TEMP: root, TMP: root };

        const mcp = spawn(process.env.FOXLOADER_TEST_CORE, ['--mcp'], { env, cwd: work, windowsHide: true });
        let stdout = '';
        mcp.stdout.setEncoding('utf8');
        mcp.stdout.on('data', d => { stdout += d; });

        mcp.stdin.end([
            { jsonrpc: '2.0', id: 1, method: 'initialize', params: {} },
            { jsonrpc: '2.0', method: 'notifications/initialized' },
            { jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'list_downloads', arguments: { status_filter: 'completed' } } },
            { jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'list_downloads', arguments: { status_filter: 'paused' } } },
            { jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'resume_download', arguments: { id: 999999 } } }
        ].map(m => JSON.stringify(m)).join('\n') + '\n');

        const [code] = await once(mcp, 'close');
        assert.equal(code, 0);

        const lines = stdout.trim().split(/\r?\n/).filter(Boolean);
        // Notification without `id` must produce NO line on stdout.
        assert.equal(lines.length, 4, `expected exactly 4 JSON-RPC responses (silent notification), got ${lines.length}: ${stdout}`);
        const parsed = lines.map(l => JSON.parse(l));
        assert.deepEqual(parsed.map(p => p.id), [1, 2, 3, 4]);

        const completedList = JSON.parse(parsed[1].result.content[0].text);
        assert.equal(completedList.length, 1);
        assert.equal(completedList[0].id, doneId);

        const pausedList = JSON.parse(parsed[2].result.content[0].text);
        assert.equal(pausedList.length, 0, 'status_filter=paused must not include Completed or Queued items');
        assert.ok(pausedId > 0);

        assert.ok(parsed[3].error, 'resume_download on unknown ID must return JSON-RPC error');
    }, { capacity: 1 });
});

test('E02: Native Messaging uses pure length-prefixed stdout and delivers to live owner on ephemeral port', async () => {
    await sandbox(async h => {
        await h.start();
        const profileDir = path.dirname(h.db);
        const root = path.dirname(profileDir);
        const work = path.join(root, 'work');
        const env = { ...process.env, USERPROFILE: root, HOME: root, APPDATA: root, LOCALAPPDATA: root, TEMP: root, TMP: root };

        const nm = spawn(process.env.FOXLOADER_TEST_CORE, ['--native'], { env, cwd: work, windowsHide: true });
        const chunks = [];
        let stderr = '';
        nm.stdout.on('data', d => chunks.push(d));
        nm.stderr.setEncoding('utf8');
        nm.stderr.on('data', d => { stderr += d; });

        nm.stdin.end(Buffer.concat([
            encodeNativeFrame({ action: 'ping' }),
            encodeNativeFrame({ action: 'add_interactive', url: 'http://127.0.0.1/native.zip', file_name: 'C:\\Temp\\native.zip' })
        ]));

        const [code] = await once(nm, 'close');
        assert.equal(code, 0, `native messaging exited non-zero: ${stderr}`);
        assert.doesNotMatch(stderr, /panicked at|no reactor running/i);

        const rawOut = Buffer.concat(chunks);
        const { frames, trailingBytes } = decodeNativeFrames(rawOut);
        assert.equal(trailingBytes, 0, 'stdout must contain only complete length-prefixed frames');
        assert.equal(frames.length, 2);
        assert.equal(frames[0].status, 'ok');
        assert.equal(frames[0].core_online, true);
        assert.equal(frames[1].status, 'ok');
        assert.equal(frames[1].delivered_to, 'owner');

        const popped = await h.api('/pop_interactive');
        assert.equal(popped.url, 'http://127.0.0.1/native.zip');
        assert.equal(popped.file_name, 'native.zip');
    }, { capacity: 0 });
});

test('R07-SOCKS5: real local RFC 1928 SOCKS5 server tunnels download cleanly', async () => {
    let socksConnects = 0;
    const socks = net.createServer(client => {
        let stage = 0;
        let pending = Buffer.alloc(0);
        let remote = null;

        client.on('data', chunk => {
            if (stage === 2) {
                if (remote) remote.write(chunk);
                return;
            }
            pending = Buffer.concat([pending, chunk]);
            if (stage === 0 && pending.length >= 2) {
                const nMethods = pending[1];
                if (pending.length < 2 + nMethods) return;
                pending = pending.subarray(2 + nMethods);
                client.write(Buffer.from([0x05, 0x00]));
                stage = 1;
            }
            if (stage === 1 && pending.length >= 4) {
                const atyp = pending[3];
                let host, port, reqLen;
                if (atyp === 0x01 && pending.length >= 10) {
                    host = `${pending[4]}.${pending[5]}.${pending[6]}.${pending[7]}`;
                    port = pending.readUInt16BE(8);
                    reqLen = 10;
                } else if (atyp === 0x03) {
                    if (pending.length < 5) return;
                    const len = pending[4];
                    if (pending.length < 7 + len) return;
                    host = pending.subarray(5, 5 + len).toString('utf8');
                    port = pending.readUInt16BE(5 + len);
                    reqLen = 7 + len;
                } else {
                    return;
                }
                const remainder = pending.subarray(reqLen);
                pending = Buffer.alloc(0);
                stage = 2;
                socksConnects++;
                remote = net.connect(port, host, () => {
                    client.write(Buffer.from([0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0]));
                    if (remainder.length > 0) remote.write(remainder);
                });
                remote.pipe(client);
                remote.on('error', () => client.destroy());
            }
        });
        client.on('error', () => remote?.destroy());
    });
    socks.listen(0, '127.0.0.1');
    await once(socks, 'listening');
    const socksPort = socks.address().port;

    try {
        await sandbox(async h => {
            const route = h.route('range', reference, 8);
            await h.start();
            const id = await h.add(route, 'socks5.bin', true);
            await h.job(id);
            assert.ok(socksConnects >= 1, `expected SOCKS5 tunnel connection, saw ${socksConnects}`);
            assert.equal(fs.readFileSync(h.file('socks5.bin')).equals(reference), true);
        }, {
            capacity: 1,
            engine: { default_threads: 1, dynamic_parts: false },
            network: { proxy_mode: 'Manual', proxy_type: 'SOCKS5', proxy_host: '127.0.0.1', proxy_port: socksPort }
        });
    } finally {
        socks.close();
    }
});

test('R07-PAC: local HTTP PAC script routes download through configured HTTP proxy', async () => {
    let proxied = 0;
    const proxy = http.createServer((req, res) => {
        proxied++;
        const target = new URL(req.url);
        const up = http.request({
            hostname: target.hostname, port: target.port, path: target.pathname + target.search,
            method: req.method, headers: req.headers
        }, upRes => {
            res.writeHead(upRes.statusCode, upRes.headers);
            upRes.pipe(res);
        });
        req.pipe(up);
    });
    proxy.listen(0, '127.0.0.1');
    await once(proxy, 'listening');
    const proxyPort = proxy.address().port;

    const pacPath = path.join(os.tmpdir(), `foxloader-pac-${process.pid}.pac`);
    fs.writeFileSync(pacPath, `function FindProxyForURL(url, host) { return "PROXY 127.0.0.1:${proxyPort}; DIRECT"; }\n`);
    try {
        await sandbox(async h => {
            const route = h.route('range', reference, 8);
            await h.start();
            const id = await h.add(route, 'pac.bin', true);
            await h.job(id);
            assert.ok(proxied >= 2, `expected PAC-selected proxy traffic, saw ${proxied}`);
            assert.equal(fs.readFileSync(h.file('pac.bin')).equals(reference), true);
        }, {
            capacity: 1,
            engine: { default_threads: 1, dynamic_parts: false },
            network: { proxy_mode: 'PAC', proxy_pac_url: pacPath }
        });
    } finally {
        proxy.close();
        proxy.closeAllConnections();
        fs.rmSync(pacPath, { force: true });
    }
});

test('R07-DoH: local DoH JSON endpoint resolves custom hostname to loopback origin', async () => {
    let dohQueries = 0;
    const doh = http.createServer((req, res) => {
        dohQueries++;
        const u = new URL(req.url, 'http://127.0.0.1');
        const name = u.searchParams.get('name') || '';
        res.writeHead(200, { 'Content-Type': 'application/dns-json' });
        res.end(JSON.stringify({
            Status: 0,
            Answer: [{ name, type: 1, TTL: 60, data: '127.0.0.1' }]
        }));
    });
    doh.listen(0, '127.0.0.1');
    await once(doh, 'listening');
    const dohPort = doh.address().port;

    try {
        await sandbox(async h => {
            const route = h.route('range', reference, 8);
            const customUrl = route.url.replace('127.0.0.1', 'fixture.fox.test');
            await h.start();
            const { id } = await h.api('/add', {
                url: customUrl, file_name: 'doh.bin', save_path: h.out, start_immediately: true, queue: 'main'
            });
            await h.job(id);
            assert.ok(dohQueries >= 1, `expected DoH JSON lookup, saw ${dohQueries}`);
            assert.equal(fs.readFileSync(h.file('doh.bin')).equals(reference), true);
        }, {
            capacity: 1,
            engine: { default_threads: 1, dynamic_parts: false },
            network: { dns_mode: 'DoH', doh_provider: 'Custom', doh_url: `http://127.0.0.1:${dohPort}/dns-query` }
        });
    } finally {
        doh.close();
        doh.closeAllConnections();
    }
});
