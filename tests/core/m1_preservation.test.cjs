// End-to-end M1 preservation tests covering R01, R05, R08, live MCP proxy (C06), and rollback drill.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { reference, sandbox, until } = require('./fixtures.cjs');

function sha256(buf) {
    return crypto.createHash('sha256').update(buf).digest('hex');
}

test('R01: commit failure when destination becomes a directory marks Failed and preserves temp file', async () => {
    await sandbox(async h => {
        const route = h.route('hold', reference);
        await h.start();

        const id = await h.add(route, 'blocked.bin', true);
        await until(() => route.pending.length > 0, Boolean, 'hold active download before directory collision');
        // Inject the directory collision after destination reservation, before commit/rename.
        fs.mkdirSync(h.file('blocked.bin'));
        route.release();

        const status = await h.job(id, row => row.status_text.includes('Error') || row.status_text === 'Completed');
        assert.notEqual(status.status_text, 'Completed', 'R01: directory collision must not report Completed');
        assert.match(status.status_text, /Commit Error|Disk Error/);
        const temps = fs.readdirSync(h.out).filter(f => f.endsWith('.ermiya'));
        assert.ok(temps.length >= 1, 'R01: partial temp file must remain for recovery');
    }, { capacity: 1, engine: { default_threads: 1, dynamic_parts: false } });
});

test('R05a: legacy database array migrates to versioned v1 schema with cold backup', async () => {
    await sandbox(async h => {
        const legacy = [{
            id: 42,
            url: 'http://127.0.0.1:1/legacy.bin',
            file_name: 'legacy.bin',
            save_path: h.out,
            queue: 'main',
            status_text: 'Paused'
        }];
        fs.writeFileSync(h.db, JSON.stringify(legacy, null, 2));

        await h.start();
        const route = h.route('range', reference);
        await h.add(route, 'new-after-migrate.bin', false);

        const v0Backup = `${h.db}.v0.bak`;
        assert.equal(fs.existsSync(v0Backup), true, 'R05: cold v0 backup must exist after migration');
        const backupData = JSON.parse(fs.readFileSync(v0Backup, 'utf8'));
        assert.equal(backupData[0].id, 42);

        const migrated = JSON.parse(fs.readFileSync(h.db, 'utf8'));
        assert.equal(migrated.schema_version, 1);
        assert.ok(migrated.revision >= 1);
        assert.ok(migrated.next_id > 43);
        assert.ok(migrated.items.some(i => i.id === 42));
        assert.ok(migrated.items.some(i => i.file_name === 'new-after-migrate.bin'));
    }, { capacity: 0 });
});

test('R05b: corrupted database.json is never silently overwritten with empty history', async () => {
    await sandbox(async h => {
        const corrupt = '{not-valid-json';
        fs.writeFileSync(h.db, corrupt);

        await h.start();
        const route = h.route('range', reference);
        await h.add(route, 'ignored.bin', false);
        await delay(200);

        assert.equal(fs.readFileSync(h.db, 'utf8'), corrupt, 'R05: corrupted DB must stay untouched for recovery');
    }, { capacity: 0 });
});

test('R08: second daemon process refuses duplicate ownership without starting workers', async () => {
    await sandbox(async h => {
        await h.start();
        const profileDir = path.dirname(h.db);
        const root = path.dirname(profileDir);
        const work = path.join(root, 'work');
        const env = { ...process.env, USERPROFILE: root, HOME: root, APPDATA: root, LOCALAPPDATA: root, TEMP: root, TMP: root };

        const second = spawn(process.env.FOXLOADER_TEST_CORE, [], { env, cwd: work, windowsHide: true });
        let stderr = '';
        second.stderr.setEncoding('utf8');
        second.stderr.on('data', chunk => { stderr += chunk; });
        await once(second, 'close');

        assert.match(stderr, /refusing to start duplicate owner/i, `expected duplicate owner refusal, got: ${stderr}`);
        const statuses = await h.api('/status');
        assert.ok(Array.isArray(statuses), 'primary owner must remain healthy');
    }, { capacity: 0 });
});

test('C06-live: MCP proxies to live daemon owner without overwriting history', async () => {
    await sandbox(async h => {
        const existing = [{
            id: 42,
            url: 'http://127.0.0.1:1/keep.bin',
            file_name: 'keep.bin',
            save_path: h.out,
            queue: 'main',
            status_text: 'Completed'
        }];
        fs.writeFileSync(h.db, JSON.stringify(existing, null, 2));
        await h.start();

        const route = h.route('range', reference);
        const profileDir = path.dirname(h.db);
        const root = path.dirname(profileDir);
        const work = path.join(root, 'work');
        const env = { ...process.env, USERPROFILE: root, HOME: root, APPDATA: root, LOCALAPPDATA: root, TEMP: root, TMP: root };

        const mcpProc = spawn(process.env.FOXLOADER_TEST_CORE, ['--mcp'], { env, cwd: work, windowsHide: true });
        let stdout = '';
        mcpProc.stdout.setEncoding('utf8');
        mcpProc.stdout.on('data', chunk => { stdout += chunk; });
        mcpProc.stdin.end([
            { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'list_downloads', arguments: {} } },
            { jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'add_download', arguments: { url: route.url, file_name: 'proxied.bin', save_path: h.out, start_immediately: false } } }
        ].map(m => JSON.stringify(m)).join('\n') + '\n');
        const [code] = await once(mcpProc, 'close');
        assert.equal(code, 0);

        const replies = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
        const listed = JSON.parse(replies[0].result.content[0].text);
        assert.ok(listed.some(item => item.id === 42), 'live MCP must return existing id=42');

        const statusAfter = await h.api('/status');
        assert.ok(statusAfter.some(item => item.id === 42));
        assert.ok(statusAfter.some(item => item.file_name === 'proxied.bin'));
    }, { capacity: 0 });
});

test('rollback-drill: restore snapshot into clean stopped profile preserves IDs and file hash', async () => {
    const startMs = performance.now();
    const snapRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'foxloader-snap-'));
    try {
        let savedDbBytes, savedFileHash, savedId;
        await sandbox(async h => {
            const route = h.route('range', reference);
            await h.start();
            savedId = await h.add(route, 'snapshot.bin', true);
            await h.job(savedId);
            await h.stop();

            savedDbBytes = fs.readFileSync(h.db);
            savedFileHash = sha256(fs.readFileSync(h.file('snapshot.bin')));
            fs.writeFileSync(path.join(snapRoot, 'database.json'), savedDbBytes);
            fs.copyFileSync(h.file('snapshot.bin'), path.join(snapRoot, 'snapshot.bin'));
        }, { capacity: 1, power: 'Shutdown' });

        await sandbox(async h => {
            const restoredDb = JSON.parse(savedDbBytes.toString('utf8'));
            for (const item of restoredDb.items) {
                item.save_path = h.out;
            }
            fs.writeFileSync(h.db, JSON.stringify(restoredDb, null, 2));
            fs.copyFileSync(path.join(snapRoot, 'snapshot.bin'), h.file('snapshot.bin'));
            await h.start();

            const items = await h.api('/status');
            assert.equal(items.length, 1);
            assert.equal(items[0].id, savedId);
            assert.equal(items[0].status_text, 'Completed');
            assert.equal(sha256(fs.readFileSync(h.file('snapshot.bin'))), savedFileHash);
            assert.doesNotMatch(h.log(), /Simulated power action|shutdown \/s|SetSuspendState/i);
        }, { capacity: 0, power: 'None' });

        const elapsedMs = Math.round(performance.now() - startMs);
        assert.ok(elapsedMs < 10_000, `rollback drill exceeded NFR-006 budget: ${elapsedMs}ms`);
        console.log(`rollback-drill restored id=${savedId} hash=${savedFileHash.slice(0, 16)} in ${elapsedMs}ms`);
    } finally {
        fs.rmSync(snapRoot, { recursive: true, maxRetries: 3 });
    }
});
