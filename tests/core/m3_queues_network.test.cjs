// End-to-end M3 queue, capacity, speed limiter, and network policy tests (FEAT-004: Q01-Q07, R06, R07).
const assert = require('node:assert/strict');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { reference, sandbox, until } = require('./fixtures.cjs');

test('Q01: Download Later and manual Pause are not auto-started by active queue ticks', async () => {
    await sandbox(async h => {
        const laterRoute = h.route('range', reference);
        const holdRoute = h.route('hold', reference);
        await h.start();

        const laterId = await h.add(laterRoute, 'later.bin', false);
        const activeId = await h.add(holdRoute, 'paused.bin', true);
        await until(() => holdRoute.pending.length > 0, Boolean, 'active job running');
        await h.api('/pause', { id: activeId });
        holdRoute.release();

        // Wait > 1.5s across at least one background process_queues tick.
        await delay(1600);
        const statuses = await h.api('/status');
        const laterRow = statuses.find(r => r.id === laterId);
        const pausedRow = statuses.find(r => r.id === activeId);

        assert.equal(laterRow.status_text, 'Added to queue', `Q01: Download Later auto-started (${laterRow.status_text})`);
        assert.equal(laterRoute.calls.length, 0, 'Q01: Download Later must not contact server');
        assert.equal(pausedRow.status_text, 'Paused', `Q01: manually paused job auto-resumed (${pausedRow.status_text})`);
    }, { capacity: 2 });
});

test('Q04: queue max_concurrent=1 runs 3 queued jobs strictly one at a time', async () => {
    await sandbox(async h => {
        const r1 = h.route('hold', reference);
        const r2 = h.route('hold', reference);
        const r3 = h.route('hold', reference);
        await h.start();

        const id1 = await h.add(r1, 'q1.bin', false);
        const id2 = await h.add(r2, 'q2.bin', false);
        const id3 = await h.add(r3, 'q3.bin', false);

        await h.api('/queue_start', { queue_id: 'main' });
        await until(() => r1.pending.length > 0, Boolean, 'first job active');
        await delay(400);
        assert.equal(r2.calls.length, 0, 'Q04: second job started while max_concurrent=1 slot was busy');
        assert.equal(r3.calls.length, 0, 'Q04: third job started while max_concurrent=1 slot was busy');

        r1.release();
        await h.job(id1);
        await until(() => r2.pending.length > 0, Boolean, 'second job active');
        assert.equal(r3.calls.length, 0, 'Q04: third job started while second held slot');

        r2.release();
        await h.job(id2);
        await until(() => r3.pending.length > 0, Boolean, 'third job active');
        r3.release();
        await h.job(id3);

        for (const name of ['q1.bin', 'q2.bin', 'q3.bin']) {
            assert.equal(fs.readFileSync(h.file(name)).equals(reference), true);
        }
    }, { capacity: 1, engine: { default_threads: 1 } });
});

test('Q05: 404 failure does not block queue capacity and explicit resume re-probes server', async () => {
    await sandbox(async h => {
        const badRoute = h.route('missing', reference);
        const goodRoute = h.route('range', reference);
        await h.start();

        const badId = await h.add(badRoute, 'missing.bin', false);
        const goodId = await h.add(goodRoute, 'healthy.bin', false);
        await h.api('/queue_start', { queue_id: 'main' });

        await h.job(badId, r => r.status_text.includes('Failed'));
        await h.job(goodId);
        assert.equal(fs.readFileSync(h.file('healthy.bin')).equals(reference), true);

        // Fix the server route and explicitly resume the failed job -> must re-probe and succeed!
        const callsBefore = badRoute.calls.length;
        badRoute.mode = 'range';
        await h.api('/resume', { id: badId });
        await h.job(badId);
        assert.ok(badRoute.calls.length > callsBefore, 'Q05: explicit resume on Failed job must re-contact server');
        assert.equal(fs.readFileSync(h.file('missing.bin')).equals(reference), true);
    }, { capacity: 1 });
});

test('Q06 & Q07: reorder and empty_queue persist across restart; unknown queue returns 404', async () => {
    await sandbox(async h => {
        const r1 = h.route('range', reference);
        const r2 = h.route('range', reference);
        await h.start();

        const badAdd = await h.request('/add', {
            url: r1.url, file_name: 'x.bin', save_path: h.out, start_immediately: false, queue: 'nonexistent_queue'
        });
        assert.equal(badAdd.status, 404, 'Q07: unknown queue on /add must return 404');

        const badStart = await h.request('/queue_start', { queue_id: 'nonexistent_queue' });
        assert.equal(badStart.status, 404, 'Q07: unknown queue on /queue_start must return 404');

        const id1 = await h.add(r1, 'one.bin', false);
        const id2 = await h.add(r2, 'two.bin', false);
        await h.api('/queue_reorder', { queue_id: 'main', item_ids: [id2, id1] });
        await h.stop();

        const db = JSON.parse(fs.readFileSync(h.db, 'utf8'));
        assert.deepEqual(db.queue_orders.main, [id2, id1], 'Q06: queue_orders persisted');

        await h.start();
        await h.api('/queue_empty', { queue_id: 'main' });
        await h.stop();
        await h.start();
        const afterEmpty = await h.api('/status');
        assert.equal(afterEmpty.find(i => i.id === id1).queue, '', 'Q06: emptied item must remain queueless after restart');
    }, { capacity: 1 });
});

test('R06: shared bandwidth limiter enforces global cap and supports live /settings and /speed_limit updates', async () => {
    await sandbox(async h => {
        const payload = Buffer.concat([reference, reference]); // 128 KiB
        const route = h.route('range', payload, 8);
        await h.start();

        // Cap at 64 KiB/s -> 128 KiB should take at least ~1.4s (accounting for 100ms burst credit).
        const t0 = performance.now();
        const id = await h.add(route, 'capped.bin', true);
        await h.job(id);
        const elapsedMs = performance.now() - t0;
        assert.ok(elapsedMs >= 1200, `R06: global 64 KiB/s cap was not enforced (elapsed=${Math.round(elapsedMs)}ms)`);
        assert.equal(fs.readFileSync(h.file('capped.bin')).equals(payload), true);

        // Live /speed_limit endpoint (E126) returns 200 for existing job and 404 for missing job.
        const okLimit = await h.api('/speed_limit', { id, speed_limit: 0 });
        assert.equal(okLimit, 'OK');
        const missingLimit = await h.request('/speed_limit', { id: 999999, speed_limit: 1024 });
        assert.equal(missingLimit.status, 404);

        // Disable global limit live via /settings without restart.
        const current = await h.api('/settings');
        current.speed_limiter.enabled = false;
        await h.api('/settings', current);
        const routeFast = h.route('range', payload, 8);
        const t1 = performance.now();
        const idFast = await h.add(routeFast, 'fast.bin', true);
        await h.job(idFast);
        assert.ok(performance.now() - t1 < 1200, 'R06: disabling global speed limiter live should remove throttle');
    }, { capacity: 1, speed: 65536, engine: { default_threads: 2, dynamic_parts: false } });
});

test('R07: per-host thread limit, custom User-Agent, local HTTP proxy, and explicit unsupported mode errors', async () => {
    // 1. Per-host rule limiting 127.0.0.1 to 1 thread and custom UA.
    await sandbox(async h => {
        const route = h.route('range', reference, 8);
        await h.start();
        const id = await h.add(route, 'host-rule.bin', true);
        await h.job(id);
        const gets = route.calls.filter(c => c.method === 'GET');
        assert.equal(gets.length, 1, `R07: per-host threads=1 should issue 1 GET, saw ${gets.length}`);
        assert.equal(gets[0].ua, 'PerHostAgent/2.0');
    }, {
        capacity: 1,
        engine: { default_threads: 4, dynamic_parts: false },
        perHost: [{ host: '127.0.0.1', threads: 1, user_agent: 'PerHostAgent/2.0' }]
    });

    // 2. Local HTTP forward proxy intercepts requests when proxy_mode=Manual.
    let proxiedRequests = 0;
    const proxy = http.createServer((clientReq, clientRes) => {
        proxiedRequests++;
        const target = new URL(clientReq.url);
        const upstream = http.request({
            hostname: target.hostname,
            port: target.port,
            path: target.pathname + target.search,
            method: clientReq.method,
            headers: clientReq.headers
        }, upRes => {
            clientRes.writeHead(upRes.statusCode, upRes.headers);
            upRes.pipe(clientRes);
        });
        clientReq.pipe(upstream);
    });
    proxy.listen(0, '127.0.0.1');
    await once(proxy, 'listening');
    const proxyPort = proxy.address().port;
    try {
        await sandbox(async h => {
            const route = h.route('range', reference, 8);
            await h.start();
            const id = await h.add(route, 'proxied.bin', true);
            await h.job(id);
            assert.ok(proxiedRequests >= 2, `R07: expected HEAD+GET via local HTTP proxy, saw ${proxiedRequests}`);
            assert.equal(fs.readFileSync(h.file('proxied.bin')).equals(reference), true);
        }, {
            capacity: 1,
            engine: { default_threads: 1, dynamic_parts: false },
            network: { proxy_mode: 'Manual', proxy_type: 'HTTP', proxy_host: '127.0.0.1', proxy_port: proxyPort }
        });
    } finally {
        proxy.close();
        proxy.closeAllConnections();
    }

    // 3. Unknown DNS mode fails explicitly instead of silently falling back to direct network.
    await sandbox(async h => {
        const route = h.route('range', reference, 4);
        await h.start();
        const id = await h.add(route, 'dns-fail.bin', true);
        const row = await h.job(id, r => r.status_text.includes('Failed') || r.status_text.includes('Network Error'));
        assert.match(row.status_text, /Unsupported DNS mode|BogusDNS/i);
        assert.equal(route.calls.length, 0, 'R07: unknown DNS mode must not silently fall back to direct network');
    }, { capacity: 1, network: { dns_mode: 'BogusDNS' } });
});
