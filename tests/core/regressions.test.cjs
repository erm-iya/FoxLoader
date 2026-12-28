// Critical P0 regression assertions (C01-C06) against the isolated test-harness core.
// Each test asserts the CORRECT post-fix behavior. On the unpatched M0 baseline, these
// tests are expected to fail with assertion errors that confirm each bug reproduces.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { alternate, reference, sandbox, until } = require('./fixtures.cjs');

function sha256(buf) {
    return crypto.createHash('sha256').update(buf).digest('hex').slice(0, 16);
}

function assertBytesEqual(actual, expected, label) {
    if (!actual.equals(expected)) {
        const zeroCount = actual.filter(b => b === 0).length;
        assert.fail(`${label} (actualLen=${actual.length}, expectedLen=${expected.length}, zeros=${zeroCount}, actualHash=${sha256(actual)}, expectedHash=${sha256(expected)})`);
    }
}

test('C01: Stop All preserves already-completed non-zero files', async () => {
    await sandbox(async h => {
        const doneRoute = h.route('range', reference);
        const activeRoute = h.route('hold', reference);
        await h.start();

        const doneId = await h.add(doneRoute, 'done.bin', true);
        await h.job(doneId);
        assertBytesEqual(fs.readFileSync(h.file('done.bin')), reference, 'precondition: done.bin matches reference');

        const activeId = await h.add(activeRoute, 'active.bin', true);
        await until(() => activeRoute.pending.length > 0, Boolean, 'active download held open');

        await h.api('/pause_all', {});
        // Allow the queue scheduler loop to tick and expose any wrongful auto-resume of Completed jobs.
        await delay(2500);
        activeRoute.release();
        await delay(300);

        assertBytesEqual(fs.readFileSync(h.file('done.bin')), reference, 'C01: done.bin must remain byte-identical after Stop All');
        assert.ok(activeId > 0);
    }, { capacity: 2, engine: { default_threads: 4, dynamic_parts: false } });
});

test('C02: Remove from list and delete_completed preserve final files even when delete_file_on_cancel is true', async () => {
    await sandbox(async h => {
        const routeA = h.route('range', reference);
        const routeB = h.route('range', reference);
        await h.start();

        const idA = await h.add(routeA, 'keep-a.bin', true);
        const idB = await h.add(routeB, 'keep-b.bin', true);
        await h.job(idA);
        await h.job(idB);
        assertBytesEqual(fs.readFileSync(h.file('keep-a.bin')), reference, 'precondition: keep-a.bin');
        assertBytesEqual(fs.readFileSync(h.file('keep-b.bin')), reference, 'precondition: keep-b.bin');

        await h.api('/delete', { id: idA, delete_from_disk: false });
        await h.api('/delete_completed', {});

        assert.equal(fs.existsSync(h.file('keep-a.bin')), true, 'C02: /delete(delete_from_disk=false) deleted final file');
        assert.equal(fs.existsSync(h.file('keep-b.bin')), true, 'C02: /delete_completed deleted final file');
    }, { capacity: 2, engine: { delete_file_on_cancel: true } });
});

test('C03a: Server ignoring Range with HTTP 200 must not complete with corrupted bytes', async () => {
    await sandbox(async h => {
        const route = h.route('ignore', reference, 8);
        await h.start();

        const id = await h.add(route, 'ignore-range.bin', true);
        const status = await h.job(id, row => row.status_text === 'Completed' || row.status_text.includes('Failed'));
        assert.equal(status.status_text, 'Completed', `Expected Completed, got ${status.status_text}`);
        assertBytesEqual(fs.readFileSync(h.file('ignore-range.bin')), reference, 'C03a: bytes corrupted when server returned 200 for Range');
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false, min_part_size: 1024 } });
});

test('C03b: Short HTTP 206 partial response must not complete with wrong bytes', async () => {
    await sandbox(async h => {
        const route = h.route('short', reference, 8);
        await h.start();

        const id = await h.add(route, 'short-range.bin', true);
        const status = await h.job(id, row => row.status_text === 'Completed' || row.status_text.includes('Failed'));
        if (status.status_text === 'Completed') {
            assertBytesEqual(fs.readFileSync(h.file('short-range.bin')), reference, 'C03b: short 206 marked Completed with corrupted bytes');
        }
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false, min_part_size: 1024 } });
});

test('C04: Single-stream download without Accept-Ranges must fetch body exactly once', async () => {
    await sandbox(async h => {
        const route = h.route('stream', reference, 3);
        await h.start();

        const id = await h.add(route, 'stream.bin', true);
        const status = await h.job(id, row => row.status_text === 'Completed' || row.status_text.includes('Failed'));
        const gets = route.calls.filter(c => c.method === 'GET');
        const tempName = fs.readdirSync(h.out).find(f => f.startsWith('stream.bin') && f.endsWith('.ermiya'));
        const tempSize = tempName ? fs.statSync(h.file(tempName)).size : 0;

        assert.equal(gets.length, 1, `C04: expected 1 GET for non-range stream, saw ${gets.length} (tempSize=${tempSize}, status=${status.status_text})`);
        assert.equal(status.status_text, 'Completed');
        assertBytesEqual(fs.readFileSync(h.file('stream.bin')), reference, 'C04: final bytes mismatch');
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false } });
});

test('C05a: Two distinct URLs with the same file name must not overwrite each other', async () => {
    await sandbox(async h => {
        const routeA = h.route('range', reference);
        const routeB = h.route('range', alternate);
        await h.start();

        const idA = await h.add(routeA, 'same.bin', true);
        await h.job(idA);
        const idB = await h.add(routeB, 'same.bin', true);
        await h.job(idB);

        const files = fs.readdirSync(h.out).filter(f => !f.endsWith('.ermiya'));
        const contents = files.map(f => fs.readFileSync(h.file(f)));
        assert.ok(
            contents.some(buf => buf.equals(reference)) && contents.some(buf => buf.equals(alternate)),
            `C05a: distinct outputs missing for same-name downloads (files=${JSON.stringify(files)})`
        );
    }, { capacity: 2 });
});

test('C05b: Stale partial .ermiya file larger than target must not contaminate final output', async () => {
    await sandbox(async h => {
        const stale = Buffer.alloc(reference.length + 2048, 0xaa);
        fs.writeFileSync(h.file('stale.bin.ermiya'), stale);

        const route = h.route('range', reference);
        await h.start();
        const id = await h.add(route, 'stale.bin', true);
        await h.job(id);

        assertBytesEqual(fs.readFileSync(h.file('stale.bin')), reference, 'C05b: stale partial file contaminated output');
    }, { capacity: 1 });
});

test('C06: MCP list_downloads and add_download must preserve existing history', async () => {
    await sandbox(async h => {
        const existing = [{
            id: 42,
            url: 'http://127.0.0.1:1/existing.bin',
            file_name: 'existing.bin',
            save_path: h.out,
            queue: 'main',
            status_text: 'Paused',
            total_size: 65536,
            downloaded: 0
        }];
        fs.writeFileSync(h.db, JSON.stringify(existing, null, 2));

        const route = h.route('range', reference);
        const [listed, added] = await h.mcp([
            { name: 'list_downloads' },
            { name: 'add_download', args: { url: route.url, file_name: 'mcp.bin', save_path: h.out, start_immediately: false } }
        ]);
        const parsedList = JSON.parse(listed);
        const savedRaw = JSON.parse(fs.readFileSync(h.db, 'utf8'));
        const savedDb = Array.isArray(savedRaw) ? savedRaw : savedRaw.items;

        assert.ok(parsedList.some(item => item.id === 42), `C06: list_downloads lost id=42 (got=${listed}, added=${added})`);
        assert.ok(savedDb.some(item => item.id === 42), `C06: database.json lost id=42 (saved ids=${savedDb.map(i => i.id).join(',')})`);
    }, { capacity: 0 });
});
