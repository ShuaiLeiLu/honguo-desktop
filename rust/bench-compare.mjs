import { performance } from 'node:perf_hooks';
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const { parseEpisodeRange } = await import('../src/components/episodeRange.js');
const { rankSearchResults } = await import('../src/components/searchRanking.mjs');
const { signCommentHeaders } = require('../src/native/danmaku-sign.js');
const watch = require('../src/native/watch-history.js');

const iterations = Number(process.argv[2] || 50000);
const rows = Array.from({ length: 200 }, (_, i) => ({
  series_id: `70000000000000${String(i + 10000).padStart(5, '0')}`,
  series_title: `测试剧${String(i % 80).padStart(4, '0')}第${(i % 5) + 1}季`,
  cover: '//p3-novel.byteimg.com/novel-pic/a~tplv.image',
  total: 60,
}));
const playback = Object.fromEntries(rows.map((r, i) => [r.series_id, {
  watched: true, vid_index: (i % 10) + 1, currentTime: 12.5, updatedAt: i * 10, knownTotal: 60, unreadEpisodes: i % 3,
}]));

let start = performance.now();
let acc = 0;
for (let i = 0; i < iterations; i++) acc += parseEpisodeRange('1-30, 45，50-60', 80).size;
const episodeMs = performance.now() - start;

start = performance.now();
let historyRows = 0;
const historyLoops = Math.max(1, Math.floor(iterations / 100));
for (let i = 0; i < historyLoops; i++) historyRows += watch.listHistory(rows, playback, true).length;
const historyMs = performance.now() - start;

const searchItems = Array.from({ length: 500 }, (_, i) => ({
  series_id: `70000000000000${String(i + 20000).padStart(5, '0')}`,
  series_title: `都市重生反击${String(i % 97).padStart(4, '0')}`,
  score: ((i * 7919) % 1000) / 10,
  heat: (i * 104729) % 100000,
}));
start = performance.now();
let ranked = 0;
const searchLoops = Math.max(1, Math.floor(iterations / 20));
for (let i = 0; i < searchLoops; i++) ranked += rankSearchResults(searchItems, `都市 重生 ${i % 10}`).length;
const searchMs = performance.now() - start;
const signLoops = Math.max(1, Math.floor(iterations / 10));
start = performance.now();
let signed = 0;
for (let i = 0; i < signLoops; i++) {
  const stamp = 1700000000000 + i;
  const nonce = Buffer.from([1,2,3,4,5,6,7,8,9,10,11,12]);
  signed += Object.keys(signCommentHeaders({ rawQuery: 'aid=8662&group_id=7412345678901234999&group_type=30&data_type=4&commit_source=3&text=benchmark', stamp, nonce, aid: '8662' })).length;
}
const signMs = performance.now() - start;
console.log(JSON.stringify({ iterations, episode_ms: episodeMs, history_ms: historyMs, search_ms: searchMs, sign_ms: signMs, checks: acc, history_rows: historyRows, ranked, signed }));
