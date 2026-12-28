// Long-running NFR verification tests:
// - NFR-001: 100 iterations of critical integrity scenarios (zero silent corruption / deletion)
// - NFR-003: 60-second shared global bandwidth cap with 3 concurrent jobs (<= 5% overshoot)
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { test } = require('node:test');
const { reference, sandbox } = require('./fixtures.cjs');

test('NFR-001: 100-iteration integrity soak (Stop All, delete-from-list, same-name, Range-ignored 200)', async () => {
    await sandbox(async h => {
        await h.start();
        for (let i = 0; i < 25; i++) {
            // 1. Stop All preserves completed non-zero file (25 rounds)
            const r1 = h.route('range', reference);
            const id1 = await h.add(r1, `soak-done-${i}.bin`, true);
            await h.job(id1);
            await h.api('/pause_all', {});
            assert.equal(fs.readFileSync(h.file(`soak-done-${i}.bin`)).equals(reference), true, `C01 iter ${i}`);

            // 2. delete(delete_from_disk=false) keeps final file even with delete_file_on_cancel=true (25 rounds)
            await h.api('/delete', { id: id1, delete_from_disk: false });
            assert.equal(fs.existsSync(h.file(`soak-done-${i}.bin`)), true, `C02 iter ${i}`);

            // 3. Server returning 200 for Range delivers exact reference bytes (25 rounds)
            const r2 = h.route('ignore', reference, 8);
            const id2 = await h.add(r2, `soak-ignore-${i}.bin`, true);
            await h.job(id2);
            assert.equal(fs.readFileSync(h.file(`soak-ignore-${i}.bin`)).equals(reference), true, `C03a iter ${i}`);
            await h.api('/delete', { id: id2, delete_from_disk: false });

            // 4. Two same-name URLs retain distinct contents (25 rounds)
            const r3 = h.route('range', reference);
            const id3 = await h.add(r3, `soak-dup-${i}.bin`, true);
            await h.job(id3);
            const r4 = h.route('range', reference);
            const id4 = await h.add(r4, `soak-dup-${i}.bin`, true);
            await h.job(id4);
            const row3 = (await h.api('/status')).find(r => r.id === id3);
            const row4 = (await h.api('/status')).find(r => r.id === id4);
            assert.notEqual(row3.file_name, row4.file_name, `C05a iter ${i}`);
            assert.equal(fs.readFileSync(h.file(row3.file_name)).equals(reference), true);
            assert.equal(fs.readFileSync(h.file(row4.file_name)).equals(reference), true);
            await h.api('/delete', { id: id3, delete_from_disk: false });
            await h.api('/delete', { id: id4, delete_from_disk: false });
        }
        console.log('NFR-001 soak: 100/100 critical checks passed with zero corruption or unwanted deletion');
    }, { capacity: 1, engine: { default_threads: 2, dynamic_parts: false, delete_file_on_cancel: true } });
});

test('NFR-003: 60-second shared global bandwidth cap with 3 concurrent jobs stays within +5%', async () => {
    const capBps = 20_480; // 20 KiB/s
    const durationSec = 60;
    const perJobBytes = 600 * 1024; // 600 KiB each -> 1.8 MiB total (> 90s at 20 KiB/s, keeps all 3 saturated for 60s)
    const bigBuf = Buffer.alloc(perJobBytes);
    for (let i = 0; i < perJobBytes; i++) bigBuf[i] = 1 + (i % 251);

    await sandbox(async h => {
        const r1 = h.route('range', bigBuf, 16);
        const r2 = h.route('range', bigBuf, 16);
        const r3 = h.route('range', bigBuf, 16);
        await h.start();

        const t0 = performance.now();
        const id1 = await h.add(r1, 'bw1.bin', true);
        const id2 = await h.add(r2, 'bw2.bin', true);
        const id3 = await h.add(r3, 'bw3.bin', true);

        await new Promise(resolve => setTimeout(resolve, durationSec * 1000));
        const elapsedSec = (performance.now() - t0) / 1000;
        const statuses = await h.api('/status');
        await h.api('/pause_all', {});

        const totalBytes = [id1, id2, id3]
            .map(id => statuses.find(s => s.id === id)?.downloaded || 0)
            .reduce((a, b) => a + b, 0);
        const measuredBps = totalBytes / elapsedSec;
        const maxAllowedBps = capBps * 1.05;
        console.log(`NFR-003 60s: totalBytes=${totalBytes} elapsed=${elapsedSec.toFixed(2)}s measured=${Math.round(measuredBps)}B/s cap=${capBps}B/s (+5%=${Math.round(maxAllowedBps)}B/s)`);
        assert.ok(totalBytes > capBps * durationSec * 0.5, `unexpectedly stalled transfer: ${totalBytes} bytes`);
        assert.ok(measuredBps <= maxAllowedBps, `NFR-003 overshoot: ${Math.round(measuredBps)} B/s > ${Math.round(maxAllowedBps)} B/s`);
    }, { capacity: 3, speed: capBps, childTimeoutMs: 90_000, engine: { default_threads: 2, dynamic_parts: false } });
});
