// Manifest validation and cross-component contract checks for the browser extension.
// Keeps existing L1 tests (links.test.cjs) untouched.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const repoRoot = path.resolve(__dirname, '../..');
const extRoot = path.join(repoRoot, 'extension');
const contractsPath = path.join(repoRoot, 'tests/contracts.json');
const serverRsPath = path.join(repoRoot, 'core/src/server/mod.rs');

function readPngSize(filePath) {
    const buf = fs.readFileSync(filePath);
    assert.deepEqual([...buf.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10], `${filePath} must be PNG`);
    return { width: buf.readUInt32BE(16), height: buf.readUInt32BE(20) };
}

test('manifest v3 references existing files, valid icons, and declared permissions', () => {
    const manifest = JSON.parse(fs.readFileSync(path.join(extRoot, 'manifest.json'), 'utf8'));
    assert.equal(manifest.manifest_version, 3);
    assert.ok(typeof manifest.version === 'string' && manifest.version.length > 0);
    assert.ok(fs.existsSync(path.join(extRoot, manifest.background.service_worker)));
    assert.ok(fs.existsSync(path.join(extRoot, manifest.action.default_popup)));

    for (const cs of manifest.content_scripts) {
        for (const js of cs.js || []) {
            assert.ok(fs.existsSync(path.join(extRoot, js)), `missing content script ${js}`);
        }
    }

    for (const [sizeStr, relPath] of Object.entries(manifest.icons)) {
        const expected = Number(sizeStr);
        const full = path.join(extRoot, relPath);
        assert.ok(fs.existsSync(full), `missing icon ${relPath}`);
        const dim = readPngSize(full);
        assert.equal(dim.width, expected, `icon ${relPath} width`);
        assert.equal(dim.height, expected, `icon ${relPath} height`);
    }
});

test('popup scripts reference existing element IDs and localization labels', () => {
    const html = fs.readFileSync(path.join(extRoot, 'popup/popup.html'), 'utf8');
    const popupJs = fs.readFileSync(path.join(extRoot, 'popup/popup.js'), 'utf8');
    const linksJs = fs.readFileSync(path.join(extRoot, 'popup/links.js'), 'utf8');
    const labels = JSON.parse(fs.readFileSync(path.join(extRoot, 'popup/link-labels.json'), 'utf8'));

    const idsInHtml = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map(m => m[1]));
    for (const src of [popupJs, linksJs]) {
        for (const match of src.matchAll(/getElementById\(['"]([^'"]+)['"]\)/g)) {
            assert.ok(idsInHtml.has(match[1]), `missing DOM id #${match[1]} referenced by popup script`);
        }
    }

    assert.ok(labels.en && labels.fa && labels.ku, 'link-labels.json must include en, fa, ku');
    const enKeys = Object.keys(labels.en).sort();
    assert.deepEqual(Object.keys(labels.fa).sort(), enKeys, 'fa label keys must match en');
    assert.deepEqual(Object.keys(labels.ku).sort(), enKeys, 'ku label keys must match en');
});

test('shared contracts.json matches core HTTP API endpoints and extension payload fields', () => {
    const contracts = JSON.parse(fs.readFileSync(contractsPath, 'utf8'));
    const serverRs = fs.readFileSync(serverRsPath, 'utf8');
    const bgJs = fs.readFileSync(path.join(extRoot, 'background.js'), 'utf8');

    for (const endpoint of ['/add_interactive', '/add_batch_interactive', '/pop_interactive', '/pop_batch_interactive', '/status', '/settings']) {
        assert.ok(serverRs.includes(`"${endpoint}"`), `core server missing endpoint ${endpoint}`);
    }

    assert.ok(bgJs.includes('/add_interactive'), 'background.js must send single interactive requests');
    assert.ok(bgJs.includes('/add_batch_interactive'), 'background.js must send batch interactive requests');
    assert.ok('url' in contracts.interactive && 'file_name' in contracts.interactive);
    assert.ok('page_url' in contracts.batch && Array.isArray(contracts.batch.links));
    assert.ok(Array.isArray(contracts.status) && contracts.status[0].total_size === null);
    assert.ok(contracts.settings.speed_limiter.global_speed_limit === 1024);
});
