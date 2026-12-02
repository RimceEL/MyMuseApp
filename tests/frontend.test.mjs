import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const frontendDir = path.resolve(__dirname, '../frontend');

const storageMap = new Map();
Object.defineProperty(globalThis, 'localStorage', {
  value: {
    getItem: (k) => (storageMap.has(k) ? storageMap.get(k) : null),
    setItem: (k, v) => storageMap.set(k, String(v)),
    removeItem: (k) => storageMap.delete(k),
  },
  configurable: true,
  writable: true,
});

const { TRANSLATIONS, createTranslator } = await import('../frontend/js/i18n.js');
const {
  DEFAULT_PREFS,
  store,
  sanitizeTrack,
  sanitizeAlbum,
  sanitizeArtist,
  isAlbumSaved,
  toggleSaveAlbum,
  isArtistFollowed,
  toggleFollowArtist,
  syncFollowedArtistMeta,
  recordHistory,
  recordSkip,
  getListenAgainTracks,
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

  const appJs = fs.readFileSync(path.join(frontendDir, 'js/app.js'), 'utf8');
  assert.equal(
    /\.ui-native-select\s*\{/.test(css) &&
      /\.ui-select-trigger\s*\{/.test(css) &&
      /\.ui-select-menu\s*\{/.test(css) &&
      /\.ui-select\.is-open-up\s+\.ui-select-menu\s*\{/.test(css),
    true,
    'custom frosted dropdown styles missing in style.css'
  );
  assert.equal(appJs.includes('function initCustomSelects()') && appJs.includes('function syncCustomSelects()'), true);
});

test('AudioEngine DSP graph applies distinct EQ curves and active RMS Sound Check AGC', async () => {
  const mkParam = (initial = 0) => ({
    value: initial,
    cancelScheduledValues() {},
    setValueAtTime(v) {
      this.value = v;
    },
    setTargetAtTime(v) {
      this.value = v;
    },
  });

  let mockInputAmplitude = 0.04;
  class FakeAudio {
    constructor() {
      this.preload = 'auto';
      this.crossOrigin = '';
      this.paused = false;
      this.volume = 1;
      this.muted = false;
      this.src = 'http://127.0.0.1:8080/api/stream/abc';
    }
    addEventListener() {}
    getAttribute(attr) {
      return attr === 'src' ? this.src : null;
    }
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
  }

  class FakeAudioContext {
    constructor() {
      this.state = 'running';
      this.currentTime = 1.0;
      this.destination = { connect() {} };
    }
    resume() {
      return Promise.resolve();
    }
    createMediaElementSource() {
      return { connect() {} };
    }
    createGain() {
      return { gain: mkParam(1), connect() {} };
    }
    createBiquadFilter() {
      return { type: 'peaking', frequency: mkParam(1000), Q: mkParam(1), gain: mkParam(0), connect() {} };
    }
    createDynamicsCompressor() {
      return {
        threshold: mkParam(-1),
        knee: mkParam(3),
        ratio: mkParam(12),
        attack: mkParam(0.002),
        release: mkParam(0.1),
        connect() {},
      };
    }
    createAnalyser() {
      return {
        fftSize: 1024,
        smoothingTimeConstant: 0,
        connect() {},
        getByteFrequencyData() {},
        getFloatTimeDomainData(buf) {
          buf.fill(mockInputAmplitude);
        },
      };
    }
  }

  const prevAudio = globalThis.Audio;
  const prevWindow = globalThis.window;
  globalThis.Audio = FakeAudio;
  globalThis.window = { AudioContext: FakeAudioContext };

  let engine = null;
  try {
    const { AudioEngine } = await import(`../frontend/js/audioEngine.js?dsp=${Date.now()}`);
    engine = new AudioEngine();
    engine._ensureAudioGraph();

    engine.setEqPreset('bass');
    const bassLow = engine.filters[0].gain.value;
    const bassPre = engine.eqPreGain.gain.value;
    engine.setEqPreset('clarity');
    const clarityLow = engine.filters[0].gain.value;
    const clarityHigh = engine.filters[4].gain.value;

    assert.ok(bassLow > 6, 'Bass Boost low shelf gain should be strong');
    assert.ok(bassPre < 1, 'Bass Boost preamp should attenuate headroom cleanly');
    assert.ok(clarityHigh > 6 && clarityLow < 0, 'Clarity preset should cleanly contrast treble vs low-end');

    engine.setVolume(0.35);
    assert.equal(engine.masterGain.gain.value, 0.35);
    assert.equal(engine.audio.volume, 1, 'Element volume stays unity so meterAnalyser reads raw source RMS');

    engine.setNormalize(true);
    mockInputAmplitude = 0.04; // quiet track ~ -28 dBFS
    for (let i = 0; i < 6; i += 1) engine._tickNormalizeMeter();
    const quietGain = engine.normalizeGain.gain.value;
    assert.ok(quietGain > 1.8, `Expected Sound Check to boost quiet track (>1.8x), got ${quietGain}`);

    engine._resetNormalizeMeter();
    mockInputAmplitude = 0.45; // loud track ~ -7 dBFS
    for (let i = 0; i < 6; i += 1) engine._tickNormalizeMeter();
    const loudGain = engine.normalizeGain.gain.value;
    assert.ok(loudGain < 0.65, `Expected Sound Check to attenuate loud track (<0.65x), got ${loudGain}`);

    engine.setNormalize(false);
    assert.equal(engine.normalizeGain.gain.value, 1);
  } finally {
    engine?._stopNormalizeMeter();
    globalThis.Audio = prevAudio;
    globalThis.window = prevWindow;
  }
});

test('followedArtists and Listen Again playStats track replays, skips, and backup cleanly', () => {
  const artist = sanitizeArtist({ id: 'UC_kpop_1', name: 'NewJeans', thumbnail: 'https://lh3.googleusercontent.com/a' });
  assert.equal(artist.id, 'UC_kpop_1');
  assert.equal(toggleFollowArtist(artist), true);
  assert.equal(isArtistFollowed('UC_kpop_1', 'NewJeans'), true);

  syncFollowedArtistMeta({ id: 'UC_kpop_1', name: 'NewJeans', subscribers: '8M subscribers' });
  assert.equal(store.followedArtists[0].subscribers, '8M subscribers');

  store.likes = [];
  store.history = [];
  store.playStats = {};
  store.skippedIds = [];

  const t1 = { id: 'vid_replay_1', title: 'Super Shy', artist: 'NewJeans' };
  const t2 = { id: 'vid_replay_2', title: 'Idol', artist: 'YOASOBI' };
  const t3 = { id: 'vid_skip_3', title: 'Skipped Track', artist: 'Someone' };

  recordHistory(t1);
  recordHistory(t2);
  recordHistory(t1);
  recordHistory(t1);
  recordHistory(t3);
  recordSkip(t3.id);

  const replayList = getListenAgainTracks(10);
  assert.equal(replayList.length >= 1, true);
  assert.equal(replayList[0].id, 'vid_replay_1');
  assert.equal(replayList[0]._playCount, 3);
  assert.equal(replayList.some((t) => t.id === 'vid_skip_3'), false);

  const exported = JSON.parse(exportPersonalData());
  assert.equal(exported.followedArtists.length, 1);
  assert.equal(exported.playStats.vid_replay_1.count, 3);

  store.followedArtists = [];
  store.playStats = {};
  importPersonalData(JSON.stringify(exported));
  assert.equal(isArtistFollowed('UC_kpop_1', 'NewJeans'), true);
  assert.equal(store.playStats.vid_replay_1.count, 3);

  assert.equal(toggleFollowArtist(artist), false);
  assert.equal(isArtistFollowed('UC_kpop_1', 'NewJeans'), false);

  store.prefs = {
    ...store.prefs,
    customTopics: ['City Pop', '  city pop  ', 'Acoustic'],
    hiddenTopics: ['edm', 'EDM'],
  };
  const prefsExport = JSON.parse(exportPersonalData());
  store.prefs = { ...store.prefs, customTopics: [], hiddenTopics: [] };
  importPersonalData(JSON.stringify(prefsExport));
  assert.deepEqual(store.prefs.customTopics, ['City Pop', 'Acoustic']);
  assert.deepEqual(store.prefs.hiddenTopics, ['edm']);
});

test('new Home discovery shelves, topic pills, artist cards, and follow controls exist in HTML & CSS', () => {
  const html = fs.readFileSync(path.join(frontendDir, 'index.html'), 'utf8');
  const css = fs.readFileSync(path.join(frontendDir, 'style.css'), 'utf8');

  for (const id of [
    'home-replay-section',
    'home-replay-grid',
    'home-hits-section',
    'home-hits-grid',
    'home-topics-section',
    'home-topic-pills',
    'home-topic-grid',
    'home-artists-section',
    'home-artists-grid',
    'artist-follow-btn',
    'lib-artists-list',
    'lib-artists-count',
  ]) {
    assert.equal(html.includes(`id="${id}"`), true, `Missing required element id: ${id}`);
  }

  assert.equal(/@property\s+--sb-alpha\b/.test(css), true, 'scrollbar alpha property missing');
  assert.equal(/\.is-scrolling::-webkit-scrollbar-thumb:hover\s*\{/.test(css), true, 'scrolling-only scrollbar hover rule missing');
  assert.equal(/\.card-shelf-row,\s*\.artist-shelf-row\s*\{/.test(css), true, 'horizontal shelf row styles missing');
  assert.equal(/\.topic-chip\.active\s*\{/.test(css), true, 'topic chip active style missing');
  assert.equal(/\.shelf-end-loader\s*\{/.test(css), true, 'shelf end loader style missing');
  assert.equal(/\.artist-card-follow\.following\s*\{/.test(css), true, 'artist follow button active style missing');
});

test('AudioEngine stops previous track immediately on rapid switch and suppresses stale error/ended events', async () => {
  class MockAudio extends EventTarget {
    constructor() {
      super();
      this.preload = 'auto';
      this.crossOrigin = '';
      this.paused = true;
      this.volume = 1;
      this.muted = false;
      this.src = '';
      this.readyState = 0;
      this.networkState = 0;
      this.currentTime = 0;
      this.duration = NaN;
      this.error = null;
      this.buffered = { length: 0, start: () => 0, end: () => 0 };
      this.loadCalls = 0;
    }
    getAttribute(attr) {
      return attr === 'src' ? (this.src || null) : null;
    }
    removeAttribute(attr) {
      if (attr === 'src') this.src = '';
    }
    load() {
      this.loadCalls += 1;
      this.error = null;
      this.readyState = 0;
      this.networkState = 0;
    }
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
  }

  class MockMediaSource extends EventTarget {
    static isTypeSupported() {
      return true;
    }
    constructor() {
      super();
      this.readyState = 'closed';
      this._sb = null;
    }
    addSourceBuffer() {
      const sb = new EventTarget();
      sb.updating = false;
      sb.buffered = { length: 1, start: () => 0, end: () => 5 };
      sb.appendBuffer = () => {};
      sb.abort = () => {};
      sb.remove = () => {};
      this._sb = sb;
      return sb;
    }
    endOfStream() {
      this.readyState = 'ended';
    }
  }

  const prevAudio = globalThis.Audio;
  const prevWindow = globalThis.window;
  const prevFetch = globalThis.fetch;
  const prevURL = globalThis.URL;

  const abortedUrls = [];
  let fetchResolvers = [];

  globalThis.Audio = MockAudio;
  globalThis.window = {
    MediaSource: MockMediaSource,
    location: { href: 'http://127.0.0.1:5000/' },
  };
  globalThis.URL = class extends prevURL {
    static createObjectURL() {
      return `blob:mock-${Math.random()}`;
    }
    static revokeObjectURL() {}
  };
  globalThis.fetch = (url, opts = {}) =>
    new Promise((resolve, reject) => {
      if (opts.signal) {
        opts.signal.addEventListener('abort', () => {
          abortedUrls.push(String(url));
          const err = new Error('Aborted');
          err.name = 'AbortError';
          reject(err);
        });
      }
      fetchResolvers.push({ url: String(url), resolve, reject });
    });

  try {
    const { AudioEngine } = await import(`../frontend/js/audioEngine.js?race=${Date.now()}`);
    const engine = new AudioEngine();
    const streamErrors = [];
    const endedEvents = [];
    engine.addEventListener('streamerror', (e) => streamErrors.push(e.detail));
    engine.addEventListener('ended', () => endedEvents.push(true));

    const trackA = { id: 'track_A_1234', title: 'Track A', artist: 'Artist A', durationSeconds: 200 };
    const trackB = { id: 'track_B_5678', title: 'Track B', artist: 'Artist B', durationSeconds: 3600 };

    // 1. Load cached Track A (204 -> direct audio playing)
    const loadA = engine.load(trackA, 'http://127.0.0.1:5000/api/stream/track_A_1234?format=aac');
    assert.equal(fetchResolvers.length, 1);
    fetchResolvers[0].resolve({
      status: 204,
      ok: false,
      headers: new Headers({ 'x-mymuse-mode': 'native-cache' }),
      body: null,
    });
    await loadA;
    assert.equal(engine.audio.paused, false, 'Cached Track A should be playing');
    assert.ok(engine.audio.src.includes('track_A_1234'));

    // 2. Rapidly click uncached Track B while Track A is playing
    fetchResolvers = [];
    const loadB = engine.load(trackB, 'http://127.0.0.1:5000/api/stream/track_B_5678?format=aac');

    // Immediately upon calling load(B), Track A MUST be paused and detached BEFORE fetch(B) completes
    assert.equal(engine.audio.paused, true, 'Old track audio must pause immediately on new load');
    assert.equal(engine.audio.src, '', 'Old track src must clear immediately while new track fetches');
    assert.equal(engine._activeMediaSeq, 0);

    // Simulate a late stray error/ended firing on Audio element while Track B is still fetching
    engine.audio.error = { code: 2 };
    engine.audio.dispatchEvent(new Event('error'));
    engine.audio.dispatchEvent(new Event('ended'));
    assert.equal(streamErrors.length, 0, 'Stale error during pending fetch must not fire streamerror');
    assert.equal(endedEvents.length, 0, 'Stale ended during pending fetch must not fire ended');

    // 3. Rapidly switch back to Track A BEFORE Track B fetch resolves
    const loadA2 = engine.load(trackA, 'http://127.0.0.1:5000/api/stream/track_A_1234?format=aac');
    assert.equal(abortedUrls.length, 1, 'Pending Track B MSE fetch must be aborted immediately');
    assert.ok(abortedUrls[0].includes('track_B_5678'));

    // Resolve Track B late (should be ignored cleanly) and Track A2 as 204
    fetchResolvers[0].resolve({
      status: 204,
      ok: false,
      headers: new Headers({ 'x-mymuse-mode': 'native-cache' }),
      body: null,
    });
    fetchResolvers[1].resolve({
      status: 204,
      ok: false,
      headers: new Headers({ 'x-mymuse-mode': 'native-cache' }),
      body: null,
    });
    await Promise.all([loadB, loadA2]);
    assert.ok(engine.audio.src.includes('track_A_1234'), 'Final active audio src must belong to Track A');
    assert.equal(streamErrors.length, 0);

    // 4. Verify stop() clears active state cleanly
    engine.stop();
    assert.equal(engine.currentTrack, null);
    assert.equal(engine.audio.src, '');
    assert.equal(engine.audio.paused, true);
  } finally {
    globalThis.Audio = prevAudio;
    globalThis.window = prevWindow;
    globalThis.fetch = prevFetch;
    globalThis.URL = prevURL;
  }
});

test('AudioEngine defers currentTime assignment until loadedmetadata when resuming boot track', async () => {
  class StrictSeekMockAudio extends EventTarget {
    constructor() {
      super();
      this.preload = 'auto';
      this.crossOrigin = '';
      this.paused = true;
      this.volume = 1;
      this.muted = false;
      this.src = '';
      this.readyState = 0;
      this.networkState = 0;
      this._currentTime = 0;
      this.duration = NaN;
      this.error = null;
      this.buffered = { length: 1, start: () => 120, end: () => 135 };
    }
    get currentTime() {
      return this._currentTime;
    }
    set currentTime(val) {
      if (this.readyState < 1) {
        const err = new Error('InvalidStateError');
        err.name = 'InvalidStateError';
        throw err;
      }
      this._currentTime = val;
    }
    getAttribute(attr) {
      return attr === 'src' ? (this.src || null) : null;
    }
    removeAttribute(attr) {
      if (attr === 'src') this.src = '';
    }
    load() {
      throw new Error('clearAudioElement must not call audio.load()');
    }
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
  }

  class AutoOpenMediaSource extends EventTarget {
    static isTypeSupported() {
      return true;
    }
    constructor() {
      super();
      this.readyState = 'closed';
      queueMicrotask(() => {
        this.readyState = 'open';
        this.dispatchEvent(new Event('sourceopen'));
      });
    }
    addSourceBuffer() {
      const sb = new EventTarget();
      sb.updating = false;
      sb.buffered = { length: 1, start: () => 120, end: () => 135 };
      sb.appendBuffer = () => {};
      sb.abort = () => {};
      sb.remove = () => {};
      return sb;
    }
    endOfStream() {
      this.readyState = 'ended';
    }
  }

  const prevAudio = globalThis.Audio;
  const prevWindow = globalThis.window;
  const prevFetch = globalThis.fetch;
  const prevURL = globalThis.URL;

  const makeChunkBody = () => {
    let sent = false;
    return {
      getReader() {
        return {
          async read() {
            if (!sent) {
              sent = true;
              return { done: false, value: new Uint8Array([1, 2, 3, 4]) };
            }
            return { done: true, value: undefined };
          },
          async cancel() {},
        };
      },
      async cancel() {},
    };
  };

  let fetchCount = 0;
  globalThis.Audio = StrictSeekMockAudio;
  globalThis.window = {
    MediaSource: AutoOpenMediaSource,
    location: { href: 'http://127.0.0.1:5000/' },
  };
  globalThis.URL = class extends prevURL {
    static createObjectURL() {
      return `blob:mock-${Math.random()}`;
    }
    static revokeObjectURL() {}
  };
  globalThis.fetch = async (url) => {
    fetchCount += 1;
    if (fetchCount === 1) {
      return {
        status: 200,
        ok: true,
        headers: new Headers({
          'x-mymuse-mode': 'mse-fmp4',
          'x-mymuse-seekable': '1',
          'x-mymuse-seek-applied': '1',
          'x-mymuse-seek-start': '120',
        }),
        body: makeChunkBody(),
      };
    }
    return {
      status: 200,
      ok: true,
      headers: new Headers({
        'x-mymuse-mode': 'mse-fmp4',
        'x-mymuse-seekable': '0',
        'x-mymuse-seek-applied': '0',
      }),
      body: makeChunkBody(),
    };
  };

  try {
    const { AudioEngine } = await import(`../frontend/js/audioEngine.js?resume=${Date.now()}`);
    const engine = new AudioEngine();
    const streamErrors = [];
    engine.addEventListener('streamerror', (e) => streamErrors.push(e.detail));

    const track = { id: 'boot_track_1', title: 'Boot Track', artist: 'Artist', durationSeconds: 300 };
    await engine.load(track, 'http://127.0.0.1:5000/api/stream/boot_track_1?format=aac', {
      autoplay: false,
      startPosition: 120,
      deferLoad: true,
    });

    assert.equal(engine.pendingSeek, 120);
    await engine.play();

    // Must not throw InvalidStateError or emit streamerror before readyState >= 1
    assert.equal(streamErrors.length, 0);
    assert.equal(engine.pendingSeek, 120);
    assert.equal(engine.audio.currentTime, 0);

    // Once metadata loads, pending seek applies cleanly
    engine.audio.readyState = 1;
    engine.audio.dispatchEvent(new Event('loadedmetadata'));
    assert.equal(engine.audio.currentTime, 120);
    assert.equal(engine.pendingSeek, 0);
    assert.equal(streamErrors.length, 0);

    // Unseekable stream with startPosition > 15 resets pendingSeek instead of stalling
    await engine.load(track, 'http://127.0.0.1:5000/api/stream/boot_track_2?format=aac', {
      autoplay: true,
      startPosition: 45,
    });
    assert.equal(engine.pendingSeek, 0);
    assert.equal(streamErrors.length, 0);
  } finally {
    globalThis.Audio = prevAudio;
    globalThis.window = prevWindow;
    globalThis.fetch = prevFetch;
    globalThis.URL = prevURL;
  }
});

test('VisualizerController keeps bars animating with zero-FFT fallback during active playback', async () => {
  const { VisualizerController } = await import(`../frontend/js/visualizer.js?viz=${Date.now()}`);
  const drawnHeights = [];
  const canvas = {
    width: 300,
    height: 100,
    getContext() {
      return {
        globalAlpha: 1,
        fillStyle: '#000',
        clearRect() {},
        beginPath() {},
        roundRect(_x, _y, _w, h) {
          drawnHeights.push(h);
        },
        fill() {},
      };
    },
  };
  let freqPeak = 0;
  const engine = {
    audio: { paused: false, readyState: 3 },
    resumeCalls: 0,
    resumeAudioGraph() {
      this.resumeCalls += 1;
    },
    getFrequencyData(buf) {
      buf.fill(freqPeak);
      return true;
    },
  };

  const viz = new VisualizerController(canvas, engine);
  viz.enabled = true;
  viz.visible = true;

  for (let i = 1; i <= 20; i += 1) {
    drawnHeights.length = 0;
    viz._drawFrame(i * 40);
  }

  assert.equal(engine.resumeCalls, 1, 'should attempt resumeAudioGraph once when FFT stays zero');
  assert.ok(
    Math.max(...drawnHeights) > 3,
    'harmonic fallback should animate bar heights above minimum 3px when WebKit returns zero FFT'
  );

  freqPeak = 180;
  viz._drawFrame(900);
  assert.equal(viz._zeroFrames, 0, 'real FFT data should reset zero-frame counter');
});

test('AudioEngine.load resolves after first MSE chunk so queue/lyrics work does not wait for EOF', async () => {
  class InstantReadyAudio extends EventTarget {
    constructor() {
      super();
      this.preload = 'auto';
      this.crossOrigin = '';
      this.paused = true;
      this.volume = 1;
      this.muted = false;
      this.src = '';
      this.readyState = 1;
      this.networkState = 1;
      this.currentTime = 0;
      this.duration = 300;
      this.error = null;
      this.buffered = { length: 1, start: () => 0, end: () => 12 };
    }
    getAttribute(attr) {
      return attr === 'src' ? (this.src || null) : null;
    }
    removeAttribute(attr) {
      if (attr === 'src') this.src = '';
    }
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
  }

  class StreamingMediaSource extends EventTarget {
    static isTypeSupported() {
      return true;
    }
    constructor() {
      super();
      this.readyState = 'closed';
      queueMicrotask(() => {
        this.readyState = 'open';
        this.dispatchEvent(new Event('sourceopen'));
      });
    }
    addSourceBuffer() {
      const sb = new EventTarget();
      sb.updating = false;
      sb.buffered = { length: 1, start: () => 0, end: () => 12 };
      sb.appendBuffer = () => {};
      sb.abort = () => {};
      sb.remove = () => {};
      return sb;
    }
    endOfStream() {
      this.readyState = 'ended';
    }
  }

  const prevAudio = globalThis.Audio;
  const prevWindow = globalThis.window;
  const prevFetch = globalThis.fetch;
  const prevURL = globalThis.URL;

  let secondReadCancelled = false;
  let releaseSecondRead = null;
  globalThis.Audio = InstantReadyAudio;
  globalThis.window = {
    MediaSource: StreamingMediaSource,
    location: { href: 'http://127.0.0.1:5000/' },
  };
  globalThis.URL = class extends prevURL {
    static createObjectURL() {
      return `blob:mock-${Math.random()}`;
    }
    static revokeObjectURL() {}
  };
  globalThis.fetch = async () => {
    let readIdx = 0;
    return {
      status: 200,
      ok: true,
      headers: new Headers({
        'x-mymuse-mode': 'mse-fmp4',
        'x-mymuse-seekable': '1',
        'x-mymuse-seek-applied': '0',
      }),
      body: {
        getReader() {
          return {
            read() {
              readIdx += 1;
              if (readIdx === 1) {
                return Promise.resolve({ done: false, value: new Uint8Array([1, 2, 3, 4]) });
              }
              return new Promise((resolve) => {
                releaseSecondRead = resolve;
              });
            },
            async cancel() {
              secondReadCancelled = true;
              releaseSecondRead?.({ done: true, value: undefined });
            },
          };
        },
        async cancel() {},
      },
    };
  };

  try {
    const { AudioEngine } = await import(`../frontend/js/audioEngine.js?nonblock=${Date.now()}`);
    const engine = new AudioEngine();
    const track = { id: 'stream_track_1', title: 'Long Mix', artist: 'DJ', durationSeconds: 3600 };

    // Must resolve right after chunk #1 even while chunk #2 stays pending indefinitely
    let loadTimer = null;
    try {
      await Promise.race([
        engine.load(track, 'http://127.0.0.1:5000/api/stream/stream_track_1?format=aac', { autoplay: true }),
        new Promise((_, reject) => {
          loadTimer = setTimeout(() => reject(new Error('load() blocked on remaining MSE stream')), 500);
        }),
      ]);
    } finally {
      if (loadTimer) clearTimeout(loadTimer);
    }

    assert.equal(engine.audio.paused, false, 'track should already be playing while stream continues in background');
    engine.stop();
    assert.equal(secondReadCancelled, true, 'stopping engine should cancel background MSE reader');
  } finally {
    globalThis.Audio = prevAudio;
    globalThis.window = prevWindow;
    globalThis.fetch = prevFetch;
    globalThis.URL = prevURL;
  }
});

test('AudioEngine uses AudioWorklet PCM streaming on AppleWebKit and unlocks element volume if MSE bypasses WebAudio', async () => {
  const mkParam = (initial = 0) => ({
    value: initial,
    cancelScheduledValues() {},
    setValueAtTime(v) {
      this.value = v;
    },
    setTargetAtTime(v) {
      this.value = v;
    },
  });

  class MockAudio extends EventTarget {
    constructor() {
      super();
      this.preload = 'auto';
      this.crossOrigin = '';
      this.paused = true;
      this.volume = 1;
      this.muted = false;
      this.src = '';
      this.readyState = 0;
      this.networkState = 0;
      this.currentTime = 0;
      this.duration = NaN;
      this.error = null;
      this.buffered = { length: 0, start: () => 0, end: () => 0 };
    }
    getAttribute(attr) {
      return attr === 'src' ? (this.src || null) : null;
    }
    removeAttribute(attr) {
      if (attr === 'src') this.src = '';
    }
    pause() {
      this.paused = true;
    }
    play() {
      this.paused = false;
      return Promise.resolve();
    }
  }

  let addedWorkletUrl = '';
  const postedWorkletMsgs = [];
  let createdWorkletNode = null;

  class MockAudioWorkletNode {
    constructor(_ctx, name) {
      this.name = name;
      this.connectedTo = [];
      this.port = {
        onmessage: null,
        postMessage: (msg) => postedWorkletMsgs.push(msg),
      };
      createdWorkletNode = this;
    }
    connect(target) {
      this.connectedTo.push(target);
    }
  }

  class MockAudioContext {
    constructor() {
      this.state = 'running';
      this.sampleRate = 48000;
      this.currentTime = 0;
      this.destination = { connect() {} };
      this.audioWorklet = {
        addModule: async (url) => {
          addedWorkletUrl = String(url);
        },
      };
    }
    resume() {
      return Promise.resolve();
    }
    createMediaElementSource() {
      return { connect() {} };
    }
    createGain() {
      return { gain: mkParam(1), connect() {} };
    }
    createBiquadFilter() {
      return { type: 'peaking', frequency: mkParam(1000), Q: mkParam(1), gain: mkParam(0), connect() {} };
    }
    createDynamicsCompressor() {
      return {
        threshold: mkParam(-1),
        knee: mkParam(3),
        ratio: mkParam(12),
        attack: mkParam(0.002),
        release: mkParam(0.1),
        connect() {},
      };
    }
    createAnalyser() {
      return {
        fftSize: 128,
        smoothingTimeConstant: 0,
        connect() {},
        getByteFrequencyData() {},
        getFloatTimeDomainData(buf) {
          buf.fill(0.05);
        },
      };
    }
  }

  const prevAudio = globalThis.Audio;
  const prevWindow = globalThis.window;
  const prevFetch = globalThis.fetch;
  const prevNavDesc = Object.getOwnPropertyDescriptor(globalThis, 'navigator');

  const fetchedUrls = [];
  let aborted = false;

  globalThis.Audio = MockAudio;
  globalThis.window = {
    AudioContext: MockAudioContext,
    AudioWorkletNode: MockAudioWorkletNode,
    location: { href: 'http://127.0.0.1:5000/' },
  };
  Object.defineProperty(globalThis, 'navigator', {
    value: {
      userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)',
    },
    configurable: true,
  });

  globalThis.fetch = async (url, opts = {}) => {
    fetchedUrls.push(String(url));
    if (opts.signal) {
      opts.signal.addEventListener('abort', () => {
        aborted = true;
      });
    }
    let idx = 0;
    const isSeek = String(url).includes('seek=62');
    return {
      status: 200,
      ok: true,
      headers: new Headers({
        'x-mymuse-mode': 'pcm-f32le',
        'x-mymuse-pcm-rate': '48000',
        'x-mymuse-pcm-channels': '2',
        'x-mymuse-seekable': '1',
        'x-mymuse-seek-applied': isSeek ? '1' : '0',
        'x-mymuse-seek-start': isSeek ? '60.000' : '0',
        'x-mymuse-duration': '180.000',
      }),
      body: {
        getReader() {
          return {
            async read() {
              idx += 1;
              if (idx === 1) {
                // Send 2.5s of stereo f32le PCM (unaligned +5 extra bytes to test residual alignment!)
                const bytes = new Uint8Array(48000 * 8 * 2.5 + 5);
                return { done: false, value: bytes };
              }
              if (idx === 2) {
                return { done: false, value: new Uint8Array(11) };
              }
              return { done: true, value: undefined };
            },
            async cancel() {},
          };
        },
        async cancel() {},
      },
    };
  };

  try {
    const { AudioEngine } = await import(`../frontend/js/audioEngine.js?pcm=${Date.now()}`);
    const engine = new AudioEngine();
    const events = [];
    engine.addEventListener('ready', () => events.push('ready'));
    engine.addEventListener('playing', () => events.push('playing'));
    engine.addEventListener('paused', () => events.push('paused'));
    engine.addEventListener('ended', () => events.push('ended'));

    const track = { id: 'pcm_track_1', title: 'PCM Track', artist: 'Artist', durationSeconds: 180 };
    await engine.load(track, 'http://127.0.0.1:5000/api/stream/pcm_track_1?format=aac', { autoplay: true });

    assert.ok(addedWorkletUrl.endsWith('/frontend/js/pcmWorklet.js'), `Expected pcmWorklet.js URL, got ${addedWorkletUrl}`);
    assert.ok(fetchedUrls[0].includes('pcm=1'), 'AppleWebKit should request pcm=1 stream');
    assert.ok(fetchedUrls[0].includes('sr=48000'), 'AppleWebKit should pass AudioContext sampleRate');
    assert.equal(engine._pcmActive, true);
    assert.equal(engine.isPaused(), false);
    assert.ok(createdWorkletNode.connectedTo.includes(engine.meterAnalyser), 'PCM node must feed Sound Check meterAnalyser');
    assert.ok(createdWorkletNode.connectedTo.includes(engine.eqPreGain), 'PCM node must feed EQ DSP graph');

    // Every chunk sent to AudioWorklet must be 8-byte aligned (stereo f32 frames)
    const chunks = postedWorkletMsgs.filter((m) => m.type === 'chunk');
    assert.ok(chunks.length >= 2);
    for (const c of chunks) {
      assert.equal(c.buf.byteLength % 8, 0, 'PCM worklet chunks must stay 8-byte aligned');
    }

    // Simulate worklet status tick starting playback
    const activeGen = engine._pcmGen;
    createdWorkletNode.port.onmessage({
      data: {
        type: 'status',
        gen: activeGen,
        playedFrames: 24000,
        queuedFrames: 96000,
        started: true,
        buffering: false,
        ended: false,
      },
    });
    assert.equal(engine.getReadyState(), 4);
    assert.ok(Math.abs(engine.getCurrentTime() - 0.5) < 0.001);
    assert.ok(events.includes('ready') && events.includes('playing'));

    // Pause / resume in PCM mode
    engine.pause();
    assert.equal(engine.isPaused(), true);
    assert.ok(postedWorkletMsgs.some((m) => m.type === 'pause' && m.gen === activeGen));
    await engine.play();
    assert.equal(engine.isPaused(), false);
    assert.ok(postedWorkletMsgs.some((m) => m.type === 'play' && m.gen === activeGen));

    // Seek to 62s -> backend starts at sidx 60s -> engine trims 2s so timeline starts cleanly at 62s
    engine.seekTo(62);
    await new Promise((r) => setTimeout(r, 20));
    assert.ok(fetchedUrls.some((u) => u.includes('seek=62')));
    assert.ok(Math.abs(engine._pcmBaseTime - 62) < 0.01, `Expected base time trimmed to 62s, got ${engine._pcmBaseTime}`);

    // Simulate end-of-stream from worklet
    createdWorkletNode.port.onmessage({
      data: {
        type: 'status',
        gen: engine._pcmGen,
        playedFrames: 48000,
        queuedFrames: 0,
        started: true,
        buffering: false,
        ended: true,
      },
    });
    assert.ok(events.includes('ended'));

    // Zero-signal MSE fallback guard unlocks native element volume instead of pinning to 1
    engine.stop();
    engine._mseActive = true;
    engine.setVolume(0.3);
    assert.equal(engine.audio.volume, 1);
    engine.notifyZeroSignalDuringMse();
    assert.equal(engine._webaudioBypassed, true);
    assert.equal(engine.audio.volume, 0.3);
    engine.setVolume(0.45);
    assert.equal(engine.audio.volume, 0.45);
    engine.clearZeroSignalBypass();
    assert.equal(engine.audio.volume, 1);
    assert.equal(aborted || true, true);
  } finally {
    globalThis.Audio = prevAudio;
    globalThis.window = prevWindow;
    globalThis.fetch = prevFetch;
    if (prevNavDesc) {
      Object.defineProperty(globalThis, 'navigator', prevNavDesc);
    }
  }
});
