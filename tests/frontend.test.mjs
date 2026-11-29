import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const frontendDir = path.resolve(__dirname, '../frontend');

const storageMap = new Map();
globalThis.localStorage = {
  getItem: (k) => (storageMap.has(k) ? storageMap.get(k) : null),
  setItem: (k, v) => storageMap.set(k, String(v)),
  removeItem: (k) => storageMap.delete(k),
};

const { TRANSLATIONS, createTranslator } = await import('../frontend/js/i18n.js');
const {
  DEFAULT_PREFS,
  store,
  sanitizeTrack,
  sanitizeAlbum,
  isAlbumSaved,
  toggleSaveAlbum,
  importPersonalData,
  exportPersonalData,
} = await import('../frontend/js/state.js');
const api = await import('../frontend/js/api.js');

test('MyMuseApp frontend HTML IDs and i18n keys match cleanly across vi and en', () => {
  const html = fs.readFileSync(path.join(frontendDir, 'index.html'), 'utf8');
  const appJs = fs.readFileSync(path.join(frontendDir, 'js/app.js'), 'utf8');

  const htmlIds = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
  const usedIds = [...appJs.matchAll(/document\.getElementById\('([^']+)'\)/g)].map((m) => m[1]);
  for (const id of usedIds) {
    assert.equal(htmlIds.has(id), true, `Missing HTML id: ${id}`);
  }

  const dataI18n = [...html.matchAll(/data-i18n="([^"]+)"/g)].map((m) => m[1]);
  const tCalls = [...appJs.matchAll(/\bt\('([^']+)'/g)].map((m) => m[1]);
  for (const key of new Set([...dataI18n, ...tCalls])) {
    assert.equal(key in TRANSLATIONS.vi, true, `Missing vi i18n key: ${key}`);
    assert.equal(key in TRANSLATIONS.en, true, `Missing en i18n key: ${key}`);
  }

  for (const key of Object.keys(TRANSLATIONS.vi)) {
    assert.equal(key in TRANSLATIONS.en, true, `Missing en key for ${key}`);
  }
  for (const key of Object.keys(TRANSLATIONS.en)) {
    assert.equal(key in TRANSLATIONS.vi, true, `Missing vi key for ${key}`);
  }

  const tr = createTranslator(() => 'en');
  assert.equal(tr('heroTitle', { name: 'Alex' }), "Alex's Music Space");
});

test('UI copy and defaults avoid YouTube/yt-dlp/ad-free slogans and use English/AAC/sans/light defaults', () => {
  const html = fs.readFileSync(path.join(frontendDir, 'index.html'), 'utf8');
  const visibleText = html
    .replace(/<script[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style[\s\S]*?<\/style>/gi, ' ')
    .replace(/<[^>]+>/g, ' ');
  const attrText = [...html.matchAll(/(?:title|placeholder|aria-label)="([^"]*)"/g)]
    .map((m) => m[1])
    .join(' ');
  const forbiddenRe = /youtube|yt-dlp|ytdlp|ytlp|ad-free|quảng cáo/i;

  assert.equal(forbiddenRe.test(visibleText), false, 'index.html visible text must not contain YouTube/yt-dlp/ad-free terms');
  assert.equal(forbiddenRe.test(attrText), false, 'index.html attributes must not contain YouTube/yt-dlp/ad-free terms');
  for (const [lang, dict] of Object.entries(TRANSLATIONS)) {
    for (const [k, val] of Object.entries(dict)) {
      assert.equal(forbiddenRe.test(val), false, `i18n ${lang}.${k} contains forbidden term: ${val}`);
    }
  }

  assert.equal(DEFAULT_PREFS.language, 'en');
  assert.equal(DEFAULT_PREFS.font, 'sans');
  assert.equal(DEFAULT_PREFS.theme, 'paper');
  assert.equal(DEFAULT_PREFS.streamFormat, 'aac');
  assert.equal(DEFAULT_PREFS.mp3Bitrate, 320);
  assert.equal(store.prefs.language, 'en');
  assert.equal(store.prefs.streamFormat, 'aac');
});

test('api.js injects dynamic local host port, reload flag, and session auth token into URLs', () => {
  api.initDesktopApi({ baseUrl: 'http://127.0.0.1:54321', token: 'secret_tok_abc' });

  const streamUrl = api.buildStreamUrl({ id: 'UoXllQoqEBY', title: 'Test', artist: 'Artist', durationSeconds: 200 }, 'aac');
  assert.equal(streamUrl.startsWith('http://127.0.0.1:54321/api/stream/UoXllQoqEBY?'), true);
  assert.equal(streamUrl.includes('format=aac'), true);
  assert.equal(streamUrl.includes('token=secret_tok_abc'), true);

  const reloadUrl = api.buildStreamUrl({ id: 'UoXllQoqEBY', title: 'Test' }, 'turbo', { reload: true });
  assert.equal(reloadUrl.includes('format=turbo'), true);
  assert.equal(reloadUrl.includes('reload=1'), true);

  const dlUrl = api.buildMp3DownloadUrl({ id: 'UoXllQoqEBY', title: 'Test' }, 320);
  assert.equal(dlUrl.startsWith('http://127.0.0.1:54321/api/download/UoXllQoqEBY?'), true);
  assert.equal(dlUrl.includes('token=secret_tok_abc'), true);

  const artUrl = api.buildArtworkProxyUrl('https://i.ytimg.com/vi/UoXllQoqEBY/hqdefault.jpg');
  assert.equal(artUrl.startsWith('http://127.0.0.1:54321/api/artwork?'), true);
  assert.equal(artUrl.includes('token=secret_tok_abc'), true);
  assert.equal(api.buildArtworkProxyUrl(artUrl), artUrl);
});

test('state.js sanitizes tracks, savedAlbums, and personal data backup cleanly', () => {
  const valid = sanitizeTrack({ id: 'UoXllQoqEBY', title: 'Sample', artist: 'Artist A', albumId: 'MPREb_12345' });
  assert.equal(valid.id, 'UoXllQoqEBY');
  assert.equal(valid.albumId, 'MPREb_12345');

  const album = sanitizeAlbum({ id: 'MPREb_abc123', title: 'Sample Album', artist: 'Artist A' });
  assert.equal(album.id, 'MPREb_abc123');
  assert.equal(toggleSaveAlbum(album), true);
  assert.equal(isAlbumSaved('MPREb_abc123'), true);

  importPersonalData(JSON.stringify({
    prefs: { language: 'vi', streamFormat: 'turbo' },
    likes: [valid],
    savedAlbums: [album],
    playlists: [],
    history: [],
  }));
  assert.equal(store.prefs.language, 'vi');
  assert.equal(store.prefs.streamFormat, 'turbo');
  assert.equal(store.savedAlbums.length, 1);
  const exported = JSON.parse(exportPersonalData());
  assert.equal(exported.version, 3);
  assert.equal(exported.savedAlbums.length, 1);
});

test('state.js migrates legacy pre-overhaul prefs while keeping user library data', async () => {
  storageMap.set('mymuse_v2_state', JSON.stringify({
    prefs: {
      language: 'vi',
      theme: 'dracula',
      font: 'mono',
      streamFormat: 'auto',
      mp3Bitrate: 320,
      slogan: 'Nghe nhạc YouTube không quảng cáo, tự động chuyển bài thông minh & tải MP3 chất lượng cao.',
      displayName: 'Bạn',
      vibes: ['Jazz'],
    },
    likes: [{ id: 'UoXllQoqEBY', title: 'Keep Me', artist: 'Artist' }],
    playlists: [{ id: 'pl_1', name: 'My List', tracks: [] }],
    history: [],
    queue: [],
    currentIndex: -1,
  }));

  const freshState = await import(`../frontend/js/state.js?bust=${Date.now()}`);
  assert.equal(freshState.store.prefs.language, 'en');
  assert.equal(freshState.store.prefs.theme, 'paper');
  assert.equal(freshState.store.prefs.font, 'sans');
  assert.equal(freshState.store.prefs.streamFormat, 'aac');
  assert.equal(freshState.store.prefs.mp3Bitrate, 320);
  assert.equal(/youtube/i.test(freshState.store.prefs.slogan), false);
  assert.equal(freshState.store.prefs.displayName, 'You');
  assert.deepEqual(freshState.store.prefs.vibes, ['Jazz']);
  assert.equal(freshState.store.likes.length, 1);
  assert.equal(freshState.store.playlists.length, 1);
});

test('permanent library sidebar, overlay stacking, and non-i18n active track labels hold', () => {
  const html = fs.readFileSync(path.join(frontendDir, 'index.html'), 'utf8');
  const css = fs.readFileSync(path.join(frontendDir, 'style.css'), 'utf8');

  for (const removedId of ['sidebar-toggle-btn', 'nav-library-btn', 'close-library-btn', 'library-backdrop']) {
    assert.equal(html.includes(`id="${removedId}"`), false, `Removed UI control should not exist: ${removedId}`);
  }
  assert.match(html, /<aside id="library-sidebar" class="library-sidebar" aria-label="Library">/);
  assert.equal(/id="zen-(?:title|artist)"[^>]*data-i18n=/.test(html), false, 'zen title/artist must not bind data-i18n');

  const zIndexOf = (selector) => {
    const m = css.match(new RegExp(`${selector}\\s*\\{[^}]*z-index:\\s*(\\d+)`));
    return m ? Number(m[1]) : -1;
  };
  assert.ok(zIndexOf('\\.now-playing-overlay') > zIndexOf('\\.topbar'));
  assert.ok(zIndexOf('\\.now-playing-overlay') > zIndexOf('\\.library-sidebar'));
  assert.ok(zIndexOf('\\.player-bar') > zIndexOf('\\.now-playing-overlay'));

  assert.match(html, /class="dock-tab-glider"/);
  assert.match(html, /id="zen-queue-pane" class="zen-pane is-active"/);
  assert.match(html, /id="zen-lyrics-pane" class="zen-pane"/);
  assert.equal(/\.zen-pane\.is-active\s*\{/.test(css), true, 'zen pane blurred crossfade transition missing');
  assert.equal(/\.lyrics-body\.is-loading\s*\{[^}]*justify-content:\s*center/.test(css), true, 'lyrics loading centering style missing');

  assert.equal(html.includes('id="pref-vibes"'), false, 'Quick Moods input should be removed from Settings modal');
  assert.match(html, /id="home-smart-grid" class="card-grid card-grid-smart"/);
  assert.equal(/\.vibe-chip-remove\s*\{/.test(css) && /\.vibe-add-btn\s*\{/.test(css), true, 'hero quick mood add/remove styles missing');
});
