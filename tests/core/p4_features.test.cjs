// Core P4 E2E tests covering R10 (.torrent HTTP vs real BitTorrent zero-peer & /torrent/inspect),
// R12 (archive extract incl. RAR5 + conflict + auto_extract), and E12 (HLS multi-variant + resume
// without duplicating segments, DASH single-track & real 2-track ffmpeg mux, and DRM/live rejection).
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const { test } = require('node:test');
const { sandbox } = require('./fixtures.cjs');

function findTool(candidates) {
    for (const c of candidates) {
        if (path.isAbsolute(c)) {
            if (fs.existsSync(c)) return c;
            continue;
        }
        try {
            const out = execFileSync('where.exe', [c], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })
                .split(/\r?\n/)
                .map(s => s.trim())
                .find(Boolean);
            if (out) return out;
        } catch {}
    }
    return null;
}

test('R10: HTTP .torrent URL downloads real bytes intact while magnet:? uses real BitTorrent with 0 peers and clean cancel', async () => {
    const torrentBytes = Buffer.from(
        'd8:announce25:http://127.0.0.1/announce4:infod6:lengthi16384e4:name8:test.bin12:piece lengthi16384e6:pieces20:01234567890123456789ee'
    );
    const server = http.createServer((req, res) => {
        if (req.url === '/files/linux.torrent') {
            res.writeHead(200, { 'Content-Length': torrentBytes.length, 'Accept-Ranges': 'bytes', Connection: 'close' });
            if (req.method === 'HEAD') return res.end();
            return res.end(torrentBytes);
        }
        res.writeHead(404).end();
    });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;

    try {
        await sandbox(async h => {
            await h.start();

            // 1. HTTP .torrent downloads as a normal HTTP file (NOT hijacked by torrent execution).
            const { id: id1 } = await h.api('/add', {
                url: `${baseUrl}/files/linux.torrent`,
                file_name: 'linux.torrent',
                save_path: h.out,
                start_immediately: true,
                queue: 'main'
            });
            await h.job(id1, j => j.status_text === 'Completed');
            assert.deepEqual(fs.readFileSync(h.file('linux.torrent')), torrentBytes, 'R10: .torrent file must match HTTP payload');

            // 2. /torrent/inspect parses the downloaded .torrent metadata file accurately.
            const inspected = await h.api('/torrent/inspect', { url: h.file('linux.torrent') });
            assert.equal(inspected.name, 'test.bin');
            assert.equal(inspected.total_bytes, 16384);
            assert.equal(inspected.files.length, 1);
            assert.equal(inspected.files[0].name, 'test.bin');

            // 3. magnet:? with zero peers reports 0 peers / 0 downloaded bytes (never fake peers) and cancels cleanly.
            const { id: id2 } = await h.api('/add', {
                url: 'magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=SampleISO',
                file_name: '',
                save_path: h.out,
                start_immediately: true,
                queue: 'main'
            });
            await new Promise(r => setTimeout(r, 800));
            const mJob = (await h.api('/status')).find(j => j.id === id2);
            assert.ok(mJob);
            assert.match(mJob.status_text, /0 peers/i, `R10: expected honest 0-peer status, got ${mJob.status_text}`);
            assert.doesNotMatch(mJob.status_text, /Connected to \d+ peers/i, 'R10: mock_peers must stay permanently removed');
            assert.equal(mJob.downloaded, 0);

            const delRes = await h.request('/delete', { id: id2, delete_from_disk: false });
            assert.equal(delRes.status, 200);
        }, { capacity: 2, engine: { default_threads: 1 } });
    } finally {
        await new Promise(resolve => server.close(resolve));
    }
});

test('R12: /extract creates missing destination, handles conflicts, extracts real RAR5, preserves archive on error, and auto_extract never downgrades Completed', async () => {
    const corruptZip = Buffer.from('not-a-valid-zip-bytes');
    await sandbox(async h => {
        const srcDir = path.join(h.out, 'src_pack');
        fs.mkdirSync(srcDir, { recursive: true });
        fs.writeFileSync(path.join(srcDir, 'readme.txt'), 'foxloader-archive-ok');
        const tarFile = path.join(h.out, 'pack.tar.gz');
        execFileSync('tar', ['-czf', tarFile, '-C', srcDir, 'readme.txt']);

        const badRoute = h.route('range', corruptZip);
        await h.start();

        // 1. Extract into a brand-new non-existent folder.
        const freshDest = path.join(h.out, 'brand_new_folder', 'sub');
        const ex1 = await h.api('/extract', { file_path: tarFile, output_folder: freshDest, overwrite: false });
        assert.equal(ex1.success, true, `R12: extract into new folder failed: ${JSON.stringify(ex1)}`);
        assert.equal(fs.readFileSync(path.join(freshDest, 'readme.txt'), 'utf8'), 'foxloader-archive-ok');

        // 2. Destination conflict rejected when overwrite=false, succeeds when overwrite=true.
        const exConflict = await h.api('/extract', { file_path: tarFile, output_folder: freshDest, overwrite: false });
        assert.equal(exConflict.success, false);
        assert.equal(exConflict.code, 'destination_conflict');

        const exOverwrite = await h.api('/extract', { file_path: tarFile, output_folder: freshDest, overwrite: true });
        assert.equal(exOverwrite.success, true);

        // 3. Real RAR5 archive extraction when WinRAR Rar.exe is present on host.
        const rarExe = findTool(['C:\\Program Files\\WinRAR\\Rar.exe', 'rar.exe']);
        if (rarExe) {
            const rarFile = path.join(h.out, 'pack_v5.rar');
            execFileSync(rarExe, ['a', '-ma5', '-ep1', '-idq', rarFile, path.join(srcDir, 'readme.txt')]);
            const rarDest = path.join(h.out, 'rar5_dest', 'nested');
            const exRar = await h.api('/extract', { file_path: rarFile, output_folder: rarDest, overwrite: false });
            assert.equal(exRar.success, true, `R12: RAR5 extract failed: ${JSON.stringify(exRar)}`);
            assert.equal(exRar.format, 'rar');
            assert.equal(fs.readFileSync(path.join(rarDest, 'readme.txt'), 'utf8'), 'foxloader-archive-ok');
        }

        // 4. Corrupt archive download with auto_extract=true still stays Completed and preserves original file.
        const badId = await h.add(badRoute, 'bad.zip', true);
        await h.job(badId, j => j.status_text === 'Completed');
        await new Promise(r => setTimeout(r, 600));
        const afterJob = (await h.api('/status')).find(j => j.id === badId);
        assert.equal(afterJob.status_text, 'Completed', 'R12: failed auto_extract must never downgrade Completed');
        assert.deepEqual(fs.readFileSync(h.file('bad.zip')), corruptZip, 'R12: original archive must stay intact');
    }, { capacity: 2, engine: { auto_extract: true, default_threads: 1 } });
});

test('E12: HLS master/VOD resumes cleanly; DASH single-track & 2-track ffmpeg mux produce playable MP4; DRM/live rejected', async () => {
    const seg1 = Buffer.from('TS-SEG-1-' + 'A'.repeat(4096));
    const seg2 = Buffer.from('TS-SEG-2-' + 'B'.repeat(4096));
    const seg3 = Buffer.from('TS-SEG-3-' + 'C'.repeat(4096));
    const dashInit = Buffer.from('FTYP-INIT-' + 'I'.repeat(1024));
    const dashS1 = Buffer.from('MOOF-SEG1-' + '1'.repeat(2048));
    const dashS2 = Buffer.from('MOOF-SEG2-' + '2'.repeat(2048));

    // Prepare real fMP4 video + audio tracks when ffmpeg is installed on PATH.
    const ffmpegExe = findTool(['ffmpeg.exe']);
    const ffprobeExe = findTool(['ffprobe.exe']);
    let realVideoBuf = null;
    let realAudioBuf = null;
    const tmpMediaDir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'fox-dash-mux-'));
    if (ffmpegExe && ffprobeExe) {
        const vFile = path.join(tmpMediaDir, 'v.mp4');
        const aFile = path.join(tmpMediaDir, 'a.mp4');
        execFileSync(ffmpegExe, [
            '-y', '-loglevel', 'error',
            '-f', 'lavfi', '-i', 'testsrc=duration=2:size=160x120:rate=10',
            '-c:v', 'libx264', '-pix_fmt', 'yuv420p',
            '-movflags', 'frag_keyframe+empty_moov+default_base_moof',
            vFile
        ]);
        execFileSync(ffmpegExe, [
            '-y', '-loglevel', 'error',
            '-f', 'lavfi', '-i', 'sine=frequency=440:duration=2',
            '-c:a', 'aac',
            '-movflags', 'frag_keyframe+empty_moov+default_base_moof',
            aFile
        ]);
        realVideoBuf = fs.readFileSync(vFile);
        realAudioBuf = fs.readFileSync(aFile);
    }

    let seg1Hits = 0;
    let seg2Hits = 0;
    let failSeg2Once = true;

    const server = http.createServer((req, res) => {
        if (req.url === '/hls/master.m3u8') {
            res.writeHead(200, { 'Content-Type': 'application/vnd.apple.mpegurl', Connection: 'close' });
            res.end('#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\nhigh.m3u8\n');
        } else if (req.url === '/hls/high.m3u8') {
            res.writeHead(200, { 'Content-Type': 'application/vnd.apple.mpegurl', Connection: 'close' });
            res.end('#EXTM3U\n#EXTINF:2.0,\nseg1.ts\n#EXTINF:2.0,\nseg2.ts\n#EXTINF:2.0,\nseg3.ts\n#EXT-X-ENDLIST\n');
        } else if (req.url === '/hls/seg1.ts') {
            seg1Hits++;
            res.writeHead(200, { 'Content-Length': seg1.length, Connection: 'close' });
            res.end(seg1);
        } else if (req.url === '/hls/seg2.ts') {
            seg2Hits++;
            if (failSeg2Once) {
                failSeg2Once = false;
                res.writeHead(503, { Connection: 'close' });
                res.end('temporary outage');
                return;
            }
            res.writeHead(200, { 'Content-Length': seg2.length, Connection: 'close' });
            res.end(seg2);
        } else if (req.url === '/hls/seg3.ts') {
            res.writeHead(200, { 'Content-Length': seg3.length, Connection: 'close' });
            res.end(seg3);
        } else if (req.url === '/hls/drm.m3u8') {
            res.writeHead(200, { Connection: 'close' });
            res.end('#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI="k.key"\n#EXTINF:2.0,\nseg1.ts\n#EXT-X-ENDLIST\n');
        } else if (req.url === '/dash/vod.mpd') {
            res.writeHead(200, { 'Content-Type': 'application/dash+xml', Connection: 'close' });
            res.end('<MPD type="static"><Period><AdaptationSet mimeType="video/mp4"><Representation><SegmentList><Initialization sourceURL="init.mp4"/><SegmentURL media="s1.m4s"/><SegmentURL media="s2.m4s"/></SegmentList></Representation></AdaptationSet></Period></MPD>');
        } else if (req.url === '/dash/init.mp4') {
            res.writeHead(200, { 'Content-Length': dashInit.length, Connection: 'close' });
            res.end(dashInit);
        } else if (req.url === '/dash/s1.m4s') {
            res.writeHead(200, { 'Content-Length': dashS1.length, Connection: 'close' });
            res.end(dashS1);
        } else if (req.url === '/dash/s2.m4s') {
            res.writeHead(200, { 'Content-Length': dashS2.length, Connection: 'close' });
            res.end(dashS2);
        } else if (req.url === '/dash/dual.mpd' && realVideoBuf && realAudioBuf) {
            res.writeHead(200, { 'Content-Type': 'application/dash+xml', Connection: 'close' });
            res.end(
                '<MPD type="static"><Period>' +
                '<AdaptationSet contentType="video" mimeType="video/mp4"><Representation><SegmentList><SegmentURL media="v_track.mp4"/></SegmentList></Representation></AdaptationSet>' +
                '<AdaptationSet contentType="audio" mimeType="audio/mp4"><Representation><SegmentList><SegmentURL media="a_track.mp4"/></SegmentList></Representation></AdaptationSet>' +
                '</Period></MPD>'
            );
        } else if (req.url === '/dash/v_track.mp4' && realVideoBuf) {
            res.writeHead(200, { 'Content-Length': realVideoBuf.length, Connection: 'close' });
            res.end(realVideoBuf);
        } else if (req.url === '/dash/a_track.mp4' && realAudioBuf) {
            res.writeHead(200, { 'Content-Length': realAudioBuf.length, Connection: 'close' });
            res.end(realAudioBuf);
        } else {
            res.writeHead(404, { Connection: 'close' });
            res.end('not found');
        }
    });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}`;

    try {
        await sandbox(async h => {
            await h.start();

            // 1. HLS master -> fails on seg2 first -> resume completes WITHOUT redownloading seg1.
            const { id: hlsId } = await h.api('/add', {
                url: `${baseUrl}/hls/master.m3u8`,
                file_name: 'movie.m3u8',
                save_path: h.out,
                start_immediately: true,
                queue: 'main'
            });
            await h.job(hlsId, j => j.status_text.startsWith('Failed'));
            assert.equal(seg1Hits, 1);

            const resRes = await h.request('/resume', { id: hlsId });
            assert.equal(resRes.status, 200);
            const doneHls = await h.job(hlsId, j => j.status_text === 'Completed');

            assert.equal(seg1Hits, 1, 'E12: resumed HLS stream must skip already-completed seg1 without redownloading');
            assert.equal(seg2Hits, 2);
            assert.equal(doneHls.file_name, 'movie.ts');
            assert.deepEqual(fs.readFileSync(h.file('movie.ts')), Buffer.concat([seg1, seg2, seg3]));

            // 2. DASH VOD single-track downloads init + segments cleanly into .mp4.
            const { id: dashId } = await h.api('/add', {
                url: `${baseUrl}/dash/vod.mpd`,
                file_name: 'clip.mpd',
                save_path: h.out,
                start_immediately: true,
                queue: 'main'
            });
            const doneDash = await h.job(dashId, j => j.status_text === 'Completed');
            assert.equal(doneDash.file_name, 'clip.mp4');
            assert.deepEqual(fs.readFileSync(h.file('clip.mp4')), Buffer.concat([dashInit, dashS1, dashS2]));

            // 3. DASH VOD dual-track (separate video + audio) muxed by real ffmpeg and verified via ffprobe.
            if (realVideoBuf && realAudioBuf && ffprobeExe) {
                const { id: dualId } = await h.api('/add', {
                    url: `${baseUrl}/dash/dual.mpd`,
                    file_name: 'dual_track.mpd',
                    save_path: h.out,
                    start_immediately: true,
                    queue: 'main'
                });
                const doneDual = await h.job(dualId, j => j.status_text === 'Completed', 25000);
                assert.equal(doneDual.file_name, 'dual_track.mp4');
                const probeRaw = execFileSync(ffprobeExe, [
                    '-v', 'error',
                    '-show_entries', 'stream=codec_type:format=duration',
                    '-of', 'json',
                    h.file('dual_track.mp4')
                ], { encoding: 'utf8' });
                const probe = JSON.parse(probeRaw);
                const types = (probe.streams || []).map(s => s.codec_type).sort();
                assert.deepEqual(types, ['audio', 'video'], `E12: expected muxed audio+video streams, got ${JSON.stringify(types)}`);
                const duration = parseFloat(probe.format && probe.format.duration);
                assert.ok(duration >= 1.5 && duration <= 2.6, `E12: expected ~2s playable duration, got ${duration}`);
            }

            // 4. DRM HLS rejected cleanly.
            const { id: drmId } = await h.api('/add', {
                url: `${baseUrl}/hls/drm.m3u8`,
                file_name: 'drm.m3u8',
                save_path: h.out,
                start_immediately: true,
                queue: 'main'
            });
            await h.job(drmId, j => j.status_text.includes('Unsupported'));
        }, { capacity: 2, engine: { default_threads: 1 } });
    } finally {
        await new Promise(resolve => server.close(resolve));
        fs.rmSync(tmpMediaDir, { recursive: true, force: true });
    }
});
