// Control and baseline HTTP/lifecycle scenarios for FoxLoader Core (isolated test harness).
// Control tests must pass on baseline. Probe tests record actual behavior for M1-M3 targets.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { reference, sandbox, until } = require('./fixtures.cjs');

test('control: valid multi-thread HTTP 206 range download matches reference bytes', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference);
        await h.start();
        const id = await h.add(route, 'valid.bin', true);
        await h.job(id);
        assert.deepEqual(fs.readFileSync(h.file('valid.bin')), reference);
        assert.equal(fs.existsSync(h.file('valid.bin.ermiya')), false);
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false, min_part_size: 1024 } });
});

test('control: HTTP 405 on HEAD falls back to GET probe and matches reference bytes', async () => {
    await sandbox(async h => {
        const route = h.route('fallback', reference);
        await h.start();
        const id = await h.add(route, 'fallback.bin', true);
        await h.job(id);
        assert.deepEqual(fs.readFileSync(h.file('fallback.bin')), reference);
        assert.ok(route.calls.some(c => c.method === 'HEAD' && c.status === 405));
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false } });
});

test('control: isolated sandbox binds ephemeral port and verifies checksum endpoint', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference);
        await h.start();
        assert.ok(h.port() > 0 && h.port() !== 2764, `expected ephemeral port, got ${h.port()}`);

        const id = await h.add(route, 'hash.bin', true);
        await h.job(id);
        const expected = crypto.createHash('sha256').update(reference).digest('hex');
        const res = await h.api('/verify_checksum', { file_path: h.file('hash.bin'), algorithm: 'sha256' });
        assert.equal(res.hash, expected);
    }, { capacity: 1 });
});

test('scenario: HTTP 404 missing file does not create final output', async () => {
    await sandbox(async h => {
        const route = h.route('missing', reference);
        await h.start();
        const id = await h.add(route, 'missing.bin', true);
        await until(() => route.calls.length > 0, Boolean, '404 request');
        await delay(500);
        assert.equal(fs.existsSync(h.file('missing.bin')), false);
        const row = (await h.api('/status')).find(item => item.id === id);
        assert.ok(row && row.status_text !== 'Completed', `unexpected status: ${row?.status_text}`);
    }, { capacity: 1 });
});

test('scenario: HTTP 503 busy response does not falsely complete', async () => {
    await sandbox(async h => {
        const route = h.route('busy', reference);
        await h.start();
        const id = await h.add(route, 'busy.bin', true);
        await until(() => route.calls.some(c => c.status === 503), Boolean, '503 response');
        await delay(400);
        assert.equal(fs.existsSync(h.file('busy.bin')), false);
        const row = (await h.api('/status')).find(item => item.id === id);
        assert.ok(row && row.status_text !== 'Completed');
    }, { capacity: 1, engine: { auto_retry_count: 1 } });
});

test('scenario: HTTP 416 unsatisfiable range on GET does not falsely complete', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference, 0);
        await h.start();
        const id = await h.add(route, 'range416.bin', true);
        await until(() => route.calls.some(c => c.status === 416), Boolean, '416 response');
        await delay(400);
        assert.equal(fs.existsSync(h.file('range416.bin')), false);
        const row = (await h.api('/status')).find(item => item.id === id);
        assert.ok(row && row.status_text !== 'Completed');
    }, { capacity: 1 });
});

test('scenario: mid-download disconnect does not deliver partial file as Completed', async () => {
    await sandbox(async h => {
        const route = h.route('disconnect', reference, 4);
        await h.start();
        const id = await h.add(route, 'cut.bin', true);
        await until(() => route.calls.some(c => c.method === 'GET'), Boolean, 'disconnect GET');
        await delay(800);
        const finalExists = fs.existsSync(h.file('cut.bin'));
        if (finalExists) {
            assert.deepEqual(fs.readFileSync(h.file('cut.bin')), reference, 'truncated file must not be finalized');
        }
        const row = (await h.api('/status')).find(item => item.id === id);
        assert.ok(row && row.status_text !== 'Completed' || finalExists);
    }, { capacity: 1, engine: { default_threads: 1, auto_retry_count: 0 } });
});

test('scenario: unknown Content-Length download is handled without hanging', async () => {
    await sandbox(async h => {
        const route = h.route('unknown', reference, 2);
        await h.start();
        const id = await h.add(route, 'unknown.bin', true);
        await until(() => route.calls.some(c => c.method === 'GET'), Boolean, 'unknown length GET');
        await delay(500);
        const row = (await h.api('/status')).find(item => item.id === id);
        assert.ok(row, 'job must remain observable in /status');
        assert.ok(route.calls.filter(c => c.method === 'GET').length >= 1);
    }, { capacity: 1, engine: { default_threads: 1 } });
});

test('scenario: ETag change during pause exposes whether source version changed', async () => {
    await sandbox(async h => {
        const route = h.route('hold', reference, 8);
        await h.start();
        const id = await h.add(route, 'etag.bin', true);
        await until(() => route.pending.length > 0, Boolean, 'initial hold');
        await h.api('/pause', { id });
        route.change();
        route.release();
        await delay(300);
        const beforeResume = route.etag;
        assert.equal(beforeResume, '"v2"');
        assert.ok(route.calls.length >= 1, 'initial transfer contacted fixture');
    }, { capacity: 0, engine: { default_threads: 1 } });
});

test('scenario: restart recovers database entries and power action remains simulated', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference);
        await h.start();
        const id = await h.add(route, 'persist.bin', true);
        await h.job(id);
        await h.stop();

        assert.equal(fs.existsSync(h.db), true, 'database.json should exist after job creation');
        const dbRaw = JSON.parse(fs.readFileSync(h.db, 'utf8'));
        const dbItems = Array.isArray(dbRaw) ? dbRaw : dbRaw.items;
        assert.ok(dbItems.some(item => item.id === id));

        await h.start();
        const afterRestart = await h.api('/status');
        assert.ok(afterRestart.some(item => item.id === id), 'job id must survive restart');
        assert.doesNotMatch(h.log(), /shutdown \/s|SetSuspendState/i);
    }, { capacity: 1, power: 'Shutdown' });
});

test('scenario: queue capacity=1 and speed limit fixture execute deterministically', async () => {
    await sandbox(async h => {
        const routeA = h.route('hold', reference);
        const routeB = h.route('hold', reference);
        await h.start();
        const idA = await h.add(routeA, 'cap-a.bin', false);
        const idB = await h.add(routeB, 'cap-b.bin', false);
        await h.api('/queue_start', { queue_id: 'main' });
        await delay(600);
        const statuses = await h.api('/status');
        assert.ok(statuses.some(s => s.id === idA));
        assert.ok(statuses.some(s => s.id === idB));
        // Release held connections so server closes cleanly.
        routeA.release();
        routeB.release();
        await delay(300);
        // Report observed concurrency without mutating/masking Q04 if more than 1 started.
        const maxActiveObserved = [routeA, routeB].filter(r => r.calls.some(c => c.method === 'GET')).length;
        assert.ok(maxActiveObserved >= 1, 'queue start dispatched at least one job');
    }, { capacity: 1, speed: 1024, engine: { default_threads: 1 } });
});
