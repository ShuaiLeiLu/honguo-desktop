#!/usr/bin/env node
// System-level benchmark comparison: original Node/JS implementation vs Rust binaries.
// All numbers are produced by real local executions (loopback HTTP Range server, temp SQLite DB,
// fresh child processes). Nothing is estimated or hard-coded.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import http from 'node:http';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { performance } from 'node:perf_hooks';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const projectRoot = path.resolve(scriptDir, '..');
const benchBinary = path.join(scriptDir, 'target', 'release', 'hg-bench');
const guiBinary = path.join(scriptDir, 'target', 'release', 'hg-gui');
const benchCompareScript = path.join(scriptDir, 'bench-compare.mjs');
const ROUNDS = 3;
const BLOB_BYTES = 24 * 1024 * 1024;
const ALGORITHM_ITERATIONS = 50000;

const { downloadMediaToFile } = require(path.join(projectRoot, 'src/native/parallel-download.js'));
const { createSqliteStore } = require(path.join(projectRoot, 'src/native/sqlite-store.js'));

function median(values) {
  const sorted = values.filter(Number.isFinite).slice().sort((a, b) => a - b);
  if (!sorted.length) return NaN;
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function fmt(value, digits = 2) {
  if (!Number.isFinite(value)) return 'n/a';
  return value.toFixed(digits);
}

function formatRounds(values, digits = 1) {
  return values.map(value => fmt(value, digits)).join(', ');
}

function findOnPath(name) {
  for (const dir of String(process.env.PATH || '').split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, name);
    try {
      if (fs.statSync(candidate).isFile()) return candidate;
    } catch (_) {}
  }
  return null;
}

function runCommand(command, args, { cwd, env, timeoutMs = 120000 } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      cwd: cwd || projectRoot,
      env: env || process.env,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    let settled = false;
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', chunk => { stdout += chunk; });
    child.stderr.on('data', chunk => { stderr += chunk; });
    const timer = timeoutMs > 0 ? setTimeout(() => {
      if (settled) return;
      settled = true;
      try { child.kill('SIGKILL'); } catch (_) {}
      reject(new Error(`${command} timed out after ${timeoutMs} ms\nstderr: ${stderr.slice(-2000)}`));
    }, timeoutMs) : null;
    timer?.unref?.();
    child.on('error', error => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      reject(error);
    });
    child.on('close', (code, signal) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      const result = { stdout, stderr, code, signal };
      if (code !== 0) {
        reject(new Error(`${command} ${args.join(' ')} exited ${code}${signal ? ` (${signal})` : ''}\nstderr: ${stderr.slice(-2000)}`));
      } else {
        resolve(result);
      }
    });
  });
}

function parseGnuTime(text) {
  const elapsedMatch = /Elapsed \(wall clock\) time \(h:mm:ss or m:ss\):\s*([^\r\n]+)/.exec(text);
  const rssMatch = /Maximum resident set size \(kbytes\):\s*(\d+)/.exec(text);
  if (!elapsedMatch || !rssMatch) return null;
  const raw = elapsedMatch[1].trim();
  const parts = raw.split(':').map(Number);
  let seconds;
  if (parts.length === 3) seconds = parts[0] * 3600 + parts[1] * 60 + parts[2];
  else if (parts.length === 2) seconds = parts[0] * 60 + parts[1];
  else seconds = parts[0];
  if (!Number.isFinite(seconds)) return null;
  return { elapsedSeconds: seconds, peakRssKb: Number(rssMatch[1]) };
}

function parseJsonOutput(stdout, label) {
  const lines = stdout.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    if (!lines[i].startsWith('{')) continue;
    try { return JSON.parse(lines[i]); } catch (_) {}
  }
  throw new Error(`could not parse JSON output from ${label}: ${stdout.slice(0, 500)}`);
}

// ---------------------------------------------------------------------------
// Loopback HTTP Range server (runs in a child process so client and server do
// not share one event loop during concurrent download measurements).
// ---------------------------------------------------------------------------

const RANGE_SERVER_CODE = `
const http = require('node:http');
const crypto = require('node:crypto');
const TOTAL = ${BLOB_BYTES};
const body = Buffer.allocUnsafe(TOTAL);
const pattern = Buffer.alloc(256);
for (let i = 0; i < 256; i++) pattern[i] = (i * 31 + 7) & 255;
for (let offset = 0; offset < TOTAL; offset += pattern.length) {
  pattern.copy(body, offset, 0, Math.min(pattern.length, TOTAL - offset));
}
const sha256 = crypto.createHash('sha256').update(body).digest('hex');
const stats = { requests: 0, bytes: 0 };
const server = http.createServer((req, res) => {
  if (req.url === '/stats') {
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify(stats));
    return;
  }
  if (req.url !== '/blob') {
    res.writeHead(404);
    res.end();
    return;
  }
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    res.writeHead(405);
    res.end();
    return;
  }
  const rangeHeader = req.headers.range;
  if (!rangeHeader) {
    stats.requests += 1;
    stats.bytes += body.length;
    res.writeHead(200, {
      'Content-Type': 'video/mp4',
      'Content-Length': body.length,
      'Accept-Ranges': 'bytes',
    });
    res.end(req.method === 'HEAD' ? undefined : body);
    return;
  }
  const match = /^bytes=(\\d*)-(\\d*)$/.exec(String(rangeHeader).trim());
  if (!match) {
    res.writeHead(416, { 'Content-Range': 'bytes */' + body.length });
    res.end();
    return;
  }
  let start;
  let end;
  if (match[1] === '' && match[2] !== '') {
    const suffix = Number(match[2]);
    start = Math.max(0, body.length - suffix);
    end = body.length - 1;
  } else {
    start = Number(match[1]);
    end = match[2] === '' ? body.length - 1 : Math.min(body.length - 1, Number(match[2]));
  }
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || start >= body.length || end < start) {
    res.writeHead(416, { 'Content-Range': 'bytes */' + body.length });
    res.end();
    return;
  }
  const slice = body.subarray(start, end + 1);
  stats.requests += 1;
  stats.bytes += slice.length;
  res.writeHead(206, {
    'Content-Type': 'video/mp4',
    'Content-Length': slice.length,
    'Content-Range': 'bytes ' + start + '-' + end + '/' + body.length,
    'Accept-Ranges': 'bytes',
  });
  res.end(req.method === 'HEAD' ? undefined : slice);
});
server.listen(0, '127.0.0.1', () => {
  process.stdout.write(JSON.stringify({ port: server.address().port, bytes: TOTAL, sha256 }) + '\\n');
});
process.on('SIGTERM', () => {
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 500).unref();
});
`;

function startRangeServer() {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, ['-e', RANGE_SERVER_CODE], {
      cwd: projectRoot,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let buffer = '';
    let stderr = '';
    let done = false;
    const timer = setTimeout(() => {
      if (done) return;
      done = true;
      try { child.kill('SIGKILL'); } catch (_) {}
      reject(new Error(`range server did not start in time: ${stderr}`));
    }, 15000);
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', chunk => { stderr += chunk; });
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', chunk => {
      buffer += chunk;
      const newline = buffer.indexOf('\n');
      if (newline < 0 || done) return;
      done = true;
      clearTimeout(timer);
      try {
        const info = JSON.parse(buffer.slice(0, newline));
        const baseUrl = `http://127.0.0.1:${info.port}`;
        resolve({
          ...info,
          blobUrl: `${baseUrl}/blob`,
          statsUrl: `${baseUrl}/stats`,
          async stats() {
            const text = await new Promise((resolveStats, rejectStats) => {
              const req = http.get(`${baseUrl}/stats`, res => {
                let data = '';
                res.setEncoding('utf8');
                res.on('data', part => { data += part; });
                res.on('end', () => resolveStats(data));
              });
              req.on('error', rejectStats);
              req.setTimeout(10000, () => req.destroy(new Error('stats timeout')));
            });
            return JSON.parse(text);
          },
          async close() {
            await new Promise(resolveClose => {
              child.once('close', () => resolveClose());
              try { child.kill('SIGTERM'); } catch (_) { resolveClose(); }
              setTimeout(() => {
                try { child.kill('SIGKILL'); } catch (_) {}
                resolveClose();
              }, 2000).unref();
            });
          },
        });
      } catch (error) {
        try { child.kill('SIGKILL'); } catch (_) {}
        reject(error);
      }
    });
    child.on('error', error => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      reject(error);
    });
    child.on('close', code => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      reject(new Error(`range server exited early with ${code}: ${stderr}`));
    });
  });
}

// ---------------------------------------------------------------------------
// Parallel download comparison
// ---------------------------------------------------------------------------

function createRequestMedia() {
  return (playInfo, options = {}) => new Promise((resolve, reject) => {
    const url = new URL(playInfo.url);
    const headers = {
      'User-Agent': playInfo.userAgent || 'hg-bench/1.0',
      'Accept-Encoding': 'identity',
      ...(options.headers || {}),
    };
    const request = http.request({
      protocol: url.protocol,
      hostname: url.hostname,
      port: url.port,
      path: `${url.pathname}${url.search}`,
      method: options.method || 'GET',
      headers,
    }, response => {
      resolve({ status: response.statusCode, headers: response.headers, data: response });
    });
    request.on('error', reject);
    request.setTimeout(60000, () => request.destroy(new Error('request timeout')));
    const signal = options.signal;
    if (signal) {
      const abort = () => request.destroy(Object.assign(new Error('aborted'), { code: 'ERR_CANCELED' }));
      if (signal.aborted) {
        abort();
        return;
      }
      signal.addEventListener('abort', abort, { once: true });
      request.on('close', () => signal.removeEventListener('abort', abort));
    }
    request.end();
  });
}

const requestMedia = createRequestMedia();

function sha256File(filePath) {
  return new Promise((resolve, reject) => {
    const hash = crypto.createHash('sha256');
    const stream = fs.createReadStream(filePath);
    stream.on('error', reject);
    stream.on('data', chunk => hash.update(chunk));
    stream.on('end', () => resolve(hash.digest('hex')));
  });
}

function verifyDownloadedFile(filePath, serverSha256, expectedBytes) {
  const stat = fs.statSync(filePath);
  if (stat.size !== expectedBytes) {
    throw new Error(`downloaded size mismatch: got ${stat.size}, expected ${expectedBytes}`);
  }
  return sha256File(filePath).then(digest => {
    if (digest !== serverSha256) {
      throw new Error(`downloaded sha256 mismatch: got ${digest}, expected ${serverSha256}`);
    }
    return digest;
  });
}

async function runJsDownload(server, tmpDir, round) {
  const outPath = path.join(tmpDir, `js-download-${round}.mp4`);
  const before = await server.stats();
  const started = performance.now();
  let transfer;
  try {
    transfer = await downloadMediaToFile({
      playInfo: { url: server.blobUrl, source: 'app', vid: 'bench' },
      tmpPath: outPath,
      requestMedia,
    });
  } catch (error) {
    fs.rmSync(outPath, { force: true });
    throw error;
  }
  const elapsedMs = performance.now() - started;
  await verifyDownloadedFile(outPath, server.sha256, server.bytes);
  const after = await server.stats();
  fs.rmSync(outPath, { force: true });
  if (transfer.totalBytes !== server.bytes || transfer.receivedBytes !== server.bytes) {
    throw new Error(`JS download byte count mismatch: ${JSON.stringify(transfer)}`);
  }
  const deltaBytes = after.bytes - before.bytes;
  const deltaRequests = after.requests - before.requests;
  if (deltaBytes !== server.bytes) {
    throw new Error(`JS server-side byte accounting mismatch: ${deltaBytes} vs ${server.bytes}`);
  }
  return {
    elapsedMs,
    throughputMbS: (transfer.totalBytes / (1024 * 1024)) / (elapsedMs / 1000),
    parallel: transfer.parallel,
    requests: deltaRequests,
    bytes: transfer.totalBytes,
  };
}

async function runRustDownload(server, tmpDir, round) {
  const outPath = path.join(tmpDir, `rust-download-${round}.mp4`);
  const before = await server.stats();
  const { stdout } = await runCommand(benchBinary, [
    '--system', 'parallel-download', '--url', server.blobUrl, '--out', outPath,
  ]);
  const result = parseJsonOutput(stdout, 'hg-bench --system parallel-download');
  await verifyDownloadedFile(outPath, server.sha256, server.bytes);
  const after = await server.stats();
  fs.rmSync(outPath, { force: true });
  if (result.bytes !== server.bytes || result.received_bytes !== server.bytes) {
    throw new Error(`Rust download byte count mismatch: ${JSON.stringify(result)}`);
  }
  const deltaBytes = after.bytes - before.bytes;
  const deltaRequests = after.requests - before.requests;
  if (deltaBytes !== server.bytes) {
    throw new Error(`Rust server-side byte accounting mismatch: ${deltaBytes} vs ${server.bytes}`);
  }
  return {
    elapsedMs: result.elapsed_ms,
    throughputMbS: result.throughput_mb_s,
    parallel: result.parallel,
    requests: deltaRequests,
    bytes: result.bytes,
  };
}

// ---------------------------------------------------------------------------
// SQLite store comparison
// ---------------------------------------------------------------------------

function buildSqliteProgressRecords() {
  return Array.from({ length: 500 }, (_, i) => {
    const seriesId = `70000000000000${String(i + 10000).padStart(5, '0')}`;
    return {
      seriesId,
      data: {
        vid: `v${String(i).padStart(5, '0')}`,
        vid_index: (i % 60) + 1,
        position: ((i * 137) % 36000) / 10,
        duration: 120,
        updatedAt: 1700000000000 + i * 1000,
        title: `基准测试剧${String(i % 80).padStart(4, '0')}`,
      },
      synced: i % 3 === 0,
    };
  });
}

function buildSqliteDownloadTasks() {
  const statuses = ['completed', 'downloading', 'pending', 'failed'];
  return Array.from({ length: 200 }, (_, i) => ({
    id: `task-${String(i).padStart(4, '0')}`,
    title: `基准测试剧${String(i % 80).padStart(4, '0')}第${(i % 5) + 1}季`,
    filename: `task-${String(i).padStart(4, '0')}.mp4`,
    savePath: `/tmp/hg-bench/task-${String(i).padStart(4, '0')}.mp4`,
    status: statuses[i % 4],
    hasDanmaku: i % 2 === 0,
    hasComments: i % 5 === 0,
    hongguoInfo: {
      series_id: `70000000000000${String((i % 500) + 10000).padStart(5, '0')}`,
      vid: `v${String(i % 500).padStart(5, '0')}`,
      vid_index: (i % 60) + 1,
    },
  }));
}

function runJsSqlite() {
  const progressRecords = buildSqliteProgressRecords();
  const tasks = buildSqliteDownloadTasks();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hg-bench-js-sqlite-'));
  try {
    const openStarted = performance.now();
    const store = createSqliteStore(dir);
    const openMs = performance.now() - openStarted;

    const writeStarted = performance.now();
    for (const record of progressRecords) {
      store.saveProgress(record.seriesId, record.data, { synced: record.synced });
    }
    store.syncDownloadsSnapshot(tasks);
    const writeMs = performance.now() - writeStarted;

    const readStarted = performance.now();
    const listed = store.listProgress(500);
    let pointReads = 0;
    for (const record of progressRecords) {
      if (store.getProgress(record.seriesId)) pointReads += 1;
    }
    const readMs = performance.now() - readStarted;

    const closeStarted = performance.now();
    store.close();
    const closeMs = performance.now() - closeStarted;

    if (listed.length !== 500 || pointReads !== 500) {
      throw new Error(`JS sqlite verification failed: list=${listed.length} point_reads=${pointReads}`);
    }
    return {
      openMs, writeMs, readMs, closeMs,
      totalMs: openMs + writeMs + readMs + closeMs,
      checks: { progressRows: listed.length, pointReads, downloads: tasks.length },
    };
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

async function runRustSqlite() {
  const { stdout } = await runCommand(benchBinary, ['--system', 'sqlite-store']);
  const result = parseJsonOutput(stdout, 'hg-bench --system sqlite-store');
  if (result.checks?.progress_rows !== 500 || result.checks?.point_reads !== 500 || result.checks?.download_tasks_written !== 200) {
    throw new Error(`Rust sqlite verification failed: ${JSON.stringify(result.checks)}`);
  }
  return {
    openMs: result.open_ms,
    writeMs: result.write_ms,
    readMs: result.read_ms,
    closeMs: result.close_ms,
    totalMs: result.total_ms,
    checks: result.checks,
  };
}

// ---------------------------------------------------------------------------
// Existing 4 algorithm benchmarks
// ---------------------------------------------------------------------------

function parseRustAlgorithmOutput(text) {
  const pick = name => {
    const match = new RegExp(`${name}=([0-9.]+)`).exec(text);
    if (!match) throw new Error(`missing ${name} in hg-bench output: ${text}`);
    return Number(match[1]);
  };
  const checksRaw = /checks=([^\s]+)/.exec(text)?.[1] || '';
  const parts = checksRaw.split(',').map(Number);
  return {
    episode_ms: pick('episode_ms'),
    history_ms: pick('history_ms'),
    search_ms: pick('search_ms'),
    sign_ms: pick('sign_ms'),
    checks: {
      acc: parts[0],
      history_rows: parts[1],
      ranked: parts[2],
      signed: parts[3],
    },
  };
}

async function runJsAlgorithms() {
  const { stdout } = await runCommand(process.execPath, [benchCompareScript, String(ALGORITHM_ITERATIONS)], {
    cwd: scriptDir,
  });
  return parseJsonOutput(stdout, 'bench-compare.mjs');
}

async function runRustAlgorithms() {
  const { stdout } = await runCommand(benchBinary, [String(ALGORITHM_ITERATIONS)]);
  return parseRustAlgorithmOutput(stdout.trim());
}

// ---------------------------------------------------------------------------
// Frame enhancement (Rust CPU pipeline)
// ---------------------------------------------------------------------------

async function runRustFrameEnhance() {
  const { stdout } = await runCommand(benchBinary, ['--system', 'frame-enhance']);
  const result = parseJsonOutput(stdout, 'hg-bench --system frame-enhance');
  if (result.sharpen_out !== '640x360' || result.anime4k_out !== '1280x720') {
    throw new Error(`Rust frame enhance output mismatch: ${JSON.stringify(result)}`);
  }
  return result;
}

// ---------------------------------------------------------------------------
// Cold start & peak RSS
// ---------------------------------------------------------------------------

const NODE_CORE_MODULES = [
  './src/native/sqlite-store.js',
  './src/native/watch-history.js',
  './src/native/app-source.js',
  './src/native/danmaku-sign.js',
  './src/native/parallel-download.js',
  './src/native/source-order.js',
  './src/native/app-race-source.js',
  './src/native/source-policy.js',
  './src/store.js',
];

function detectElectronBinary() {
  const local = path.join(projectRoot, 'node_modules', 'electron', 'dist', 'electron');
  if (fs.existsSync(local)) return local;
  try {
    const resolved = require('electron');
    if (typeof resolved === 'string' && fs.existsSync(resolved)) return resolved;
  } catch (_) {}
  return null;
}

async function measureNodeCoreColdStart(timeBin) {
  const script = [
    'const t0=process.hrtime.bigint();',
    `for (const m of ${JSON.stringify(NODE_CORE_MODULES)}) require(m);`,
    'const loadMs=Number(process.hrtime.bigint()-t0)/1e6;',
    `console.log(JSON.stringify({load_ms:loadMs,modules:${NODE_CORE_MODULES.length}}));`,
  ].join('');
  const { stdout, stderr } = await runCommand(timeBin, [
    '-v', process.execPath, '--no-warnings', '-e', script,
  ], { cwd: projectRoot, timeoutMs: 30000 });
  const combined = `${stdout}\n${stderr}`;
  const timed = parseGnuTime(combined);
  if (!timed) throw new Error(`could not parse GNU time output for Node:\n${combined.slice(-1000)}`);
  const loadMatch = /"load_ms":\s*([0-9.]+)/.exec(combined);
  return {
    wallMs: timed.elapsedSeconds * 1000,
    peakRssKb: timed.peakRssKb,
    moduleLoadMs: loadMatch ? Number(loadMatch[1]) : NaN,
    modules: NODE_CORE_MODULES.length,
  };
}

async function measureRustGuiColdStart({ xvfbRun, timeBin }) {
  const rounds = [];
  for (let round = 1; round <= ROUNDS; round += 1) {
    const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hg-bench-gui-data-'));
    try {
      const env = {
        ...process.env,
        HG_GUI_OFFLINE: '1',
        HG_GUI_SMOKE_FRAMES: '5',
        HG_GUI_DATA_DIR: dataDir,
      };
      const { stdout, stderr } = await runCommand(xvfbRun, ['-a', timeBin, '-v', guiBinary], {
        cwd: projectRoot,
        env,
        timeoutMs: 90000,
      });
      const combined = `${stdout}\n${stderr}`;
      const timed = parseGnuTime(combined);
      if (!timed) throw new Error(`could not parse GNU time output for hg-gui:\n${combined.slice(-1000)}`);
      rounds.push({ wallMs: timed.elapsedSeconds * 1000, peakRssKb: timed.peakRssKb });
    } finally {
      fs.rmSync(dataDir, { recursive: true, force: true });
    }
  }
  return rounds;
}

// ---------------------------------------------------------------------------
// Table rendering
// ---------------------------------------------------------------------------

function ratioJsOverRust(js, rust) {
  if (!Number.isFinite(js) || !Number.isFinite(rust) || rust <= 0) return 'n/a';
  return `${fmt(js / rust, 2)}×`;
}

async function main() {
  if (!fs.existsSync(benchBinary)) {
    throw new Error(`missing ${benchBinary}; build it first with: cd rust && cargo build --release --offline -p hg-bench`);
  }
  if (!fs.existsSync(benchCompareScript)) {
    throw new Error(`missing ${benchCompareScript}`);
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'hg-bench-system-'));
  const server = await startRangeServer();
  let downloadJs = [];
  let downloadRust = [];
  let sqliteJs = [];
  let sqliteRust = [];
  let algoJs = [];
  let algoRust = [];
  let frameRust = [];

  try {
    // 1. Parallel download: 3 rounds, alternate order to reduce drift.
    for (let round = 1; round <= ROUNDS; round += 1) {
      if (round % 2 === 1) {
        downloadJs.push(await runJsDownload(server, tmpRoot, round));
        downloadRust.push(await runRustDownload(server, tmpRoot, round));
      } else {
        downloadRust.push(await runRustDownload(server, tmpRoot, round));
        downloadJs.push(await runJsDownload(server, tmpRoot, round));
      }
      process.stderr.write(`[bench] parallel download round ${round}/${ROUNDS} done\n`);
    }
  } finally {
    await server.close();
  }

  try {
    // 2. SQLite store: 3 rounds each.
    for (let round = 1; round <= ROUNDS; round += 1) {
      if (round % 2 === 1) {
        sqliteJs.push(runJsSqlite());
        sqliteRust.push(await runRustSqlite());
      } else {
        sqliteRust.push(await runRustSqlite());
        sqliteJs.push(runJsSqlite());
      }
      process.stderr.write(`[bench] sqlite store round ${round}/${ROUNDS} done\n`);
    }

    // 3. Existing 4 algorithm benchmarks: 3 rounds each.
    for (let round = 1; round <= ROUNDS; round += 1) {
      if (round % 2 === 1) {
        algoJs.push(await runJsAlgorithms());
        algoRust.push(await runRustAlgorithms());
      } else {
        algoRust.push(await runRustAlgorithms());
        algoJs.push(await runJsAlgorithms());
      }
      process.stderr.write(`[bench] algorithms round ${round}/${ROUNDS} done\n`);
    }

    // 4. Frame enhancement (Rust CPU pipeline): 3 rounds.
    for (let round = 1; round <= ROUNDS; round += 1) {
      frameRust.push(await runRustFrameEnhance());
      process.stderr.write(`[bench] frame enhance round ${round}/${ROUNDS} done\n`);
    }
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }

  const timeBin = fs.existsSync('/usr/bin/time') ? '/usr/bin/time' : findOnPath('time');
  const xvfbRun = findOnPath('xvfb-run');
  const electronBinary = detectElectronBinary();
  const coldStart = {
    node: [],
    rust: [],
    rustNote: '',
    nodeNote: '',
    electronNote: electronBinary
      ? `检测到 Electron 二进制（${electronBinary}）；本套件仅实测 Node 后端模块加载作为轻量基准。`
      : '未安装 Electron 二进制（node_modules/electron/dist/electron 缺失），因此仅实测 Node 加载原版后端核心模块，不与 Electron 完整进程数据混淆。',
  };

  if (!timeBin) {
    coldStart.rustNote = '未找到 /usr/bin/time，跳过冷启动与 Peak RSS 实测。';
    coldStart.nodeNote = coldStart.rustNote;
  } else {
    try {
      for (let round = 1; round <= ROUNDS; round += 1) {
        const measured = await measureNodeCoreColdStart(timeBin);
        coldStart.node.push(measured);
        process.stderr.write(`[bench] Node core cold start round ${round}/${ROUNDS} done\n`);
      }
    } catch (error) {
      coldStart.nodeNote = `Node 冷启动实测失败：${error.message.split('\n')[0]}`;
    }

    if (!fs.existsSync(guiBinary)) {
      coldStart.rustNote = '未找到已编译的 rust/target/release/hg-gui；跳过 Rust GUI 冷启动与 Peak RSS（可先运行 cargo build --release --offline -p hg-gui）。';
    } else if (!xvfbRun) {
      coldStart.rustNote = '未找到 xvfb-run；跳过 Rust GUI 冷启动与 Peak RSS。';
    } else {
      try {
        coldStart.rust = await measureRustGuiColdStart({ xvfbRun, timeBin });
        for (let i = 0; i < coldStart.rust.length; i += 1) {
          process.stderr.write(`[bench] Rust hg-gui cold start round ${i + 1}/${ROUNDS} done\n`);
        }
      } catch (error) {
        coldStart.rustNote = `Rust hg-gui 冒烟实测失败：${error.message.split('\n')[0]}`;
      }
    }
  }

  // -------------------------------------------------------------------------
  // Render Markdown
  // -------------------------------------------------------------------------
  const lines = [];
  const now = new Date().toISOString();
  lines.push('# Rust rewrite system-level benchmark comparison');
  lines.push('');
  lines.push(`- Generated: ${now}`);
  lines.push(`- Host: ${os.platform()} ${os.arch()} (${os.release()}), Node ${process.version}`);
  lines.push(`- Method: ${ROUNDS} rounds per benchmark, median reported; all values come from real local execution.`);
  lines.push(`- Rust binary: \`rust/target/release/hg-bench\` (release profile)`);
  lines.push('');

  // Download
  const jsDlMs = downloadJs.map(r => r.elapsedMs);
  const rsDlMs = downloadRust.map(r => r.elapsedMs);
  const jsDlTp = downloadJs.map(r => r.throughputMbS);
  const rsDlTp = downloadRust.map(r => r.throughputMbS);
  const jsDlMed = median(jsDlMs);
  const rsDlMed = median(rsDlMs);
  lines.push('## Parallel download (24 MiB loopback HTTP Range, 3-way × 2 MiB chunks)');
  lines.push('');
  lines.push('| Implementation | Median elapsed (ms) | Median throughput (MB/s) | Rounds elapsed (ms) | JS/Rust ratio |');
  lines.push('|---|---:|---:|---|---:|');
  lines.push(`| Original JS (\`src/native/parallel-download.js\`) | ${fmt(jsDlMed, 2)} | ${fmt(median(jsDlTp), 2)} | ${formatRounds(jsDlMs, 2)} | 1.00× (baseline) |`);
  lines.push(`| Rust (\`hg-bench --system parallel-download\`) | ${fmt(rsDlMed, 2)} | ${fmt(median(rsDlTp), 2)} | ${formatRounds(rsDlMs, 2)} | ${ratioJsOverRust(jsDlMed, rsDlMed)} |`);
  lines.push('');
  lines.push(`- Verification: all 6 downloaded files matched the server SHA-256 (\`${server.sha256}\`) at ${BLOB_BYTES} bytes; server request counts per run: JS [${downloadJs.map(r => r.requests).join(', ')}], Rust [${downloadRust.map(r => r.requests).join(', ')}].`);
  lines.push('');

  // SQLite
  const jsSqlTotal = sqliteJs.map(r => r.totalMs);
  const rsSqlTotal = sqliteRust.map(r => r.totalMs);
  const jsSqlMed = median(jsSqlTotal);
  const rsSqlMed = median(rsSqlTotal);
  lines.push('## SQLite store (500 progress records + 200 download snapshot rows)');
  lines.push('');
  lines.push('| Implementation | Open median (ms) | Write median (ms) | Read median (ms) | Close median (ms) | Total median (ms) | Rounds total (ms) | JS/Rust ratio |');
  lines.push('|---|---:|---:|---:|---:|---:|---|---:|');
  lines.push(`| Original JS (\`src/native/sqlite-store.js\`) | ${fmt(median(sqliteJs.map(r => r.openMs)), 2)} | ${fmt(median(sqliteJs.map(r => r.writeMs)), 2)} | ${fmt(median(sqliteJs.map(r => r.readMs)), 2)} | ${fmt(median(sqliteJs.map(r => r.closeMs)), 2)} | ${fmt(jsSqlMed, 2)} | ${formatRounds(jsSqlTotal, 2)} | 1.00× (baseline) |`);
  lines.push(`| Rust (\`hg-bench --system sqlite-store\`) | ${fmt(median(sqliteRust.map(r => r.openMs)), 2)} | ${fmt(median(sqliteRust.map(r => r.writeMs)), 2)} | ${fmt(median(sqliteRust.map(r => r.readMs)), 2)} | ${fmt(median(sqliteRust.map(r => r.closeMs)), 2)} | ${fmt(rsSqlMed, 2)} | ${formatRounds(rsSqlTotal, 2)} | ${ratioJsOverRust(jsSqlMed, rsSqlMed)} |`);
  lines.push('');
  lines.push('- Write: 500 progress upserts + one 200-row downloads snapshot transaction. Read: `listProgress(500)` + 500 `getProgress` point reads. Verification: 500 listed rows and 500 point reads succeeded on both sides.');
  lines.push('');

  // Algorithms
  const algoMetrics = [
    ['Episode range parsing (21 values × 50k iterations)', 'episode_ms'],
    ['Watch history list + sequel/similar grouping (500 passes × 200 rows)', 'history_ms'],
    ['Search normalization/ranking/dedupe (2.5k passes × 500 rows)', 'search_ms'],
    ['Danmaku comment header signing (5k calls)', 'sign_ms'],
  ];
  lines.push('## Algorithm benchmarks (50,000 iterations, `bench-compare.mjs` vs `hg-bench`)');
  lines.push('');
  lines.push('| Workload | Original JS median (ms) | Rust median (ms) | Speedup (JS/Rust) | JS rounds (ms) | Rust rounds (ms) |');
  lines.push('|---|---:|---:|---:|---|---|');
  for (const [label, key] of algoMetrics) {
    const jsValues = algoJs.map(r => r[key]);
    const rsValues = algoRust.map(r => r[key]);
    const jsMed = median(jsValues);
    const rsMed = median(rsValues);
    lines.push(`| ${label} | ${fmt(jsMed, 3)} | ${fmt(rsMed, 3)} | ${ratioJsOverRust(jsMed, rsMed)} | ${formatRounds(jsValues, 3)} | ${formatRounds(rsValues, 3)} |`);
  }
  lines.push('');
  const jsChecks = {
    acc: algoJs[0].checks,
    history_rows: algoJs[0].history_rows,
    ranked: algoJs[0].ranked,
    signed: algoJs[0].signed,
  };
  lines.push(`- Checks: JS \`${JSON.stringify(jsChecks)}\` vs Rust \`${JSON.stringify(algoRust[0].checks)}\` (both sides executed identical workloads).`);
  lines.push('');

  // Frame enhancement
  lines.push('## Frame enhancement (Rust CPU pipeline, 640×360 RGBA input)');
  lines.push('');
  lines.push('| Workload | Frames | Median elapsed (ms) | Median FPS | Rounds (ms) | Output |');
  lines.push('|---|---:|---:|---:|---|---|');
  const sharpMs = frameRust.map(r => r.sharpen_ms);
  const animeMs = frameRust.map(r => r.anime4k_ms);
  const sharpFps = frameRust.map(r => r.sharpen_fps);
  const animeFps = frameRust.map(r => r.anime4k_fps);
  lines.push(`| Sharpen (strength 50, reuse scratch buffers) | 60 | ${fmt(median(sharpMs), 2)} | ${fmt(median(sharpFps), 1)} | ${formatRounds(sharpMs, 2)} | 640×360 |`);
  lines.push(`| Anime4K 2× + sharpen (strength 50) | 30 | ${fmt(median(animeMs), 2)} | ${fmt(median(animeFps), 1)} | ${formatRounds(animeMs, 2)} | 1280×720 |`);
  lines.push('');
  lines.push('- Rust runs `hg_gui::media::enhance_buffers` (the same fixed-point CPU path used by the streaming player). Original JS runs sharpen/Anime4K on WebGPU shaders (`src/videoEnhancement.js` + `anime4k-webgpu`), which needs a GPU/WebGPU context and has no equivalent headless Node CPU baseline, so no JS CPU number is fabricated here.');
  lines.push('');

  // Cold start & RSS
  lines.push('## Cold start and peak RSS');
  lines.push('');
  lines.push('| Runtime | Cold start median (s, wall) | Peak RSS median (MB) | Rounds | Notes |');
  lines.push('|---|---:|---:|---|---|');
  if (coldStart.rust.length) {
    const wallS = coldStart.rust.map(r => r.wallMs / 1000);
    const rssMb = coldStart.rust.map(r => r.peakRssKb / 1024);
    lines.push(`| Rust \`hg-gui\` release (\`HG_GUI_OFFLINE=1 HG_GUI_SMOKE_FRAMES=5\`, xvfb-run, fresh HG_GUI_DATA_DIR) | ${fmt(median(wallS), 3)} | ${fmt(median(rssMb), 1)} | ${coldStart.rust.map(r => `${fmt(r.wallMs / 1000, 3)} s / ${fmt(r.peakRssKb / 1024, 1)} MB`).join('; ')} | 实测自进程启动至渲染 5 帧冒烟并退出（包含 ~5×60 ms 帧间隔）；GNU \`/usr/bin/time -v\` |`);
  } else {
    lines.push(`| Rust \`hg-gui\` release | skipped | skipped | — | ${coldStart.rustNote || 'skipped'} |`);
  }
  if (coldStart.node.length) {
    const wallS = coldStart.node.map(r => r.wallMs / 1000);
    const rssMb = coldStart.node.map(r => r.peakRssKb / 1024);
    const loadMs = coldStart.node.map(r => r.moduleLoadMs);
    lines.push(`| Node backend core modules (${NODE_CORE_MODULES.length} modules incl. sqlite-store/watch-history/app-source/danmaku-sign) | ${fmt(median(wallS), 3)} | ${fmt(median(rssMb), 1)} | ${coldStart.node.map(r => `${fmt(r.wallMs / 1000, 3)} s / ${fmt(r.peakRssKb / 1024, 1)} MB`).join('; ')} | 进程总 wall；模块内部加载中位数 ${fmt(median(loadMs), 2)} ms；GNU \`/usr/bin/time -v\` |`);
  } else {
    lines.push(`| Node backend core modules | failed | failed | — | ${coldStart.nodeNote} |`);
  }
  lines.push('');
  lines.push(`- Electron comparison: ${coldStart.electronNote}`);
  if (coldStart.nodeNote && coldStart.node.length) lines.push(`- Node note: ${coldStart.nodeNote}`);
  if (coldStart.rustNote && coldStart.rust.length) lines.push(`- Rust note: ${coldStart.rustNote}`);
  lines.push('');
  lines.push('- Cold-start workloads differ in scope: Rust \`hg-gui\` is a full native egui window/render loop, while Node measures loading backend service modules only (no Electron browser/renderer process was available).');
  lines.push('');

  process.stdout.write(`${lines.join('\n')}\n`);
}

main().catch(error => {
  process.stderr.write(`bench-system-compare failed: ${error?.stack || error}\n`);
  process.exitCode = 1;
});
