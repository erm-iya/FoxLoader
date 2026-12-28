// End-to-end M2 transfer & resume tests (FEAT-003: C03, C04, R02, R03, R04, R11).
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { reference, sandbox, until } = require('./fixtures.cjs');

test('M2-threads: 1, 2, 16, and 32 threads with dynamic_parts off and on match reference bytes', async () => {
    const bigRef = Buffer.concat([reference, reference, reference, reference]); // 256 KiB
    for (const dynamic_parts of [false, true]) {
        for (const default_threads of [1, 2, 16, 32]) {
            await sandbox(async h => {
                const route = h.route('range', bigRef, 64);
                await h.start();
                const name = `t${default_threads}-d${dynamic_parts ? 1 : 0}.bin`;
                const id = await h.add(route, name, true);
                const row = await h.job(id, r => r.status_text === 'Completed' || r.status_text.includes('Failed') || r.status_text.includes('Error'));
                assert.equal(row.status_text, 'Completed', `threads=${default_threads}, dynamic=${dynamic_parts}: ${row.status_text}`);
                assert.equal(
                    fs.readFileSync(h.file(name)).equals(bigRef),
                    true,
                    `byte mismatch for threads=${default_threads}, dynamic=${dynamic_parts}`
                );
            }, { capacity: 1, engine: { default_threads, dynamic_parts, min_part_size: 1024 } });
        }
    }
});

test('M2-zero-byte: empty 0-byte file completes cleanly without range error', async () => {
    await sandbox(async h => {
        const route = h.route('range', Buffer.alloc(0), 4);
        await h.start();
        const id = await h.add(route, 'empty.bin', true);
        await h.job(id);
        assert.equal(fs.readFileSync(h.file('empty.bin')).length, 0);
    }, { capacity: 1, engine: { default_threads: 4, dynamic_parts: false } });
});

test('R02: auto_retry_count=1 issues at most 2 GET attempts on 503 and /status stays responsive during backoff', async () => {
    await sandbox(async h => {
        const route = h.route('busy', reference, 8);
        await h.start();
        const id = await h.add(route, 'retry503.bin', true);

        await until(() => route.calls.some(c => c.status === 503), Boolean, 'first 503');
        // Measure /status responsiveness during the 2-second retry backoff (must not block on part lock).
        const t0 = performance.now();
        await h.api('/status');
        const statusMs = performance.now() - t0;
        assert.ok(statusMs < 400, `/status blocked during retry backoff: ${statusMs.toFixed(1)}ms`);

        const row = await h.job(id, r => r.status_text.includes('Failed'));
        assert.match(row.status_text, /503|Failed/);
        const gets = route.calls.filter(c => c.method === 'GET');
        assert.ok(gets.length <= 2, `R02: expected at most 2 GET attempts for retry=1, saw ${gets.length}`);
    }, { capacity: 1, engine: { default_threads: 1, auto_retry_count: 1, auto_retry_interval_secs: 2 } });
});

test('R03a: paused ranged download resumes from persisted offset after restart', async () => {
    await sandbox(async h => {
        const route = h.route('hold', reference, 8);
        await h.start();
        const id = await h.add(route, 'resume-ok.bin', true);
        await until(() => route.pending.length > 0, Boolean, 'first 512 bytes held');
        await delay(100);
        await h.api('/pause', { id });
        route.release();
        await delay(250);
        await h.stop();

        // Switch route to normal range mode before restart and resume.
        route.mode = 'range';
        await h.start();
        const beforeGets = route.calls.filter(c => c.method === 'GET').length;
        await h.api('/resume', { id });
        await h.job(id);

        const resumeGets = route.calls.filter(c => c.method === 'GET').slice(beforeGets);
        assert.ok(resumeGets.length >= 1, 'R03: resume must issue range GET');
        assert.notEqual(resumeGets[0].range, 'bytes=0-', 'R03: resume should continue from persisted offset, not bytes=0-');
        assert.equal(fs.readFileSync(h.file('resume-ok.bin')).equals(reference), true);
    }, { capacity: 1, engine: { default_threads: 1, dynamic_parts: false } });
});

test('R03b: ETag change after pause prevents mixing old and new source bytes', async () => {
    await sandbox(async h => {
        const route = h.route('hold', reference, 8);
        await h.start();
        const id = await h.add(route, 'etag-changed.bin', true);
        await until(() => route.pending.length > 0, Boolean, 'initial 512 bytes');
        await delay(100);
        await h.api('/pause', { id });
        route.release();
        await delay(250);

        route.change();
        route.mode = 'range';
        await h.api('/resume', { id });
        const row = await h.job(id, r => r.status_text.includes('Resume Error') || r.status_text.includes('Failed') || r.status_text === 'Completed');
        assert.notEqual(row.status_text, 'Completed', 'R03: changed ETag must not silently complete mixed output');
        assert.equal(fs.existsSync(h.file('etag-changed.bin')), false);
    }, { capacity: 1, engine: { default_threads: 1, dynamic_parts: false } });
});

test('R04: explicit user filename overrides server Content-Disposition and persists Completed in DB', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference, 8, { 'Content-Disposition': 'attachment; filename="server.bin"' });
        await h.start();
        const id = await h.add(route, 'named.bin', true);
        const row = await h.job(id);
        assert.equal(row.file_name, 'named.bin');
        assert.equal(fs.existsSync(h.file('named.bin')), true);
        assert.equal(fs.existsSync(h.file('server.bin')), false);

        const db = JSON.parse(fs.readFileSync(h.db, 'utf8'));
        const item = db.items.find(i => i.id === id);
        assert.equal(item.file_name, 'named.bin');
        assert.equal(item.status_text, 'Completed');
    }, { capacity: 1 });
});

test('R11: streaming checksum separates computation from expected_hash verification and reports 404 on missing file', async () => {
    await sandbox(async h => {
        const route = h.route('range', reference);
        await h.start();
        const id = await h.add(route, 'check.bin', true);
        await h.job(id);

        const expected = crypto.createHash('sha256').update(reference).digest('hex');
        const computeOnly = await h.api('/verify_checksum', { file_path: h.file('check.bin'), algorithm: 'sha256' });
        assert.equal(computeOnly.hash, expected);
        assert.equal(computeOnly.matches, null);

        const matched = await h.api('/verify_checksum', { file_path: h.file('check.bin'), algorithm: 'sha256', expected_hash: expected.toUpperCase() });
        assert.equal(matched.matches, true);

        const mismatched = await h.api('/verify_checksum', { file_path: h.file('check.bin'), algorithm: 'sha256', expected_hash: '0'.repeat(64) });
        assert.equal(mismatched.matches, false);

        const missing = await h.request('/verify_checksum', { file_path: h.file('nope.bin'), algorithm: 'sha256' });
        assert.equal(missing.status, 404);
    }, { capacity: 1 });
});
