const STORAGE_KEY = 'mymuse_v2_state';
const CURRENT_UI_VERSION = 2;

const VALID_THEMES = new Set(['paper', 'obsidian', 'ocean', 'matcha', 'vinyl', 'dracula']);
const VALID_FONTS = new Set(['sans', 'system', 'vietnam', 'grotesk', 'serif', 'mono']);
const VALID_FORMATS = new Set(['aac', 'turbo', 'opus', 'auto']);
const VALID_BITRATES = new Set([128, 192, 256, 320]);
const VALID_EQ = new Set(['flat', 'bass', 'vocal', 'clarity', 'night']);
const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;

const LEGACY_SLOGANS = new Set([
  'Nghe nhạc YouTube không quảng cáo, tự động chuyển bài thông minh & tải MP3 chất lượng cao.',
  'Ad-free YouTube music streaming, smart continuous autoplay & high-quality MP3 downloads.',
]);

export const DEFAULT_PREFS = {
  uiVersion: CURRENT_UI_VERSION,
  language: 'en',
  displayName: 'You',
  slogan: 'Your personal space for effortless listening.',
  theme: 'paper',
  customAccent: '',
  font: 'sans',
  auraEnabled: true,
  visualizerEnabled: true,
  streamFormat: 'aac',
  mp3Bitrate: 320,
  eqPreset: 'flat',
  normalizeAudio: false,
  autoplay: true,
  volume: 0.85,
  muted: false,
  vibes: ['Lo-fi Chill', 'Acoustic Evening', 'Deep Focus', 'Indie Vibes', 'Synthwave Night', 'Jazz Coffee'],
};

function sanitizeSlogan(raw) {
  if (typeof raw !== 'string') return DEFAULT_PREFS.slogan;
  const trimmed = raw.trim().slice(0, 120);
  if (!trimmed || LEGACY_SLOGANS.has(trimmed) || /youtube/i.test(trimmed)) {
    return DEFAULT_PREFS.slogan;
  }
  return trimmed;
}

function sanitizePrefs(raw) {
  const p = raw && typeof raw === 'object' ? raw : {};
  const vol = Number(p.volume);
  const bitrate = Number(p.mp3Bitrate);
  return {
    uiVersion: CURRENT_UI_VERSION,
    language: p.language === 'vi' ? 'vi' : 'en',
    displayName: typeof p.displayName === 'string' && p.displayName.trim()
      ? p.displayName.slice(0, 32)
      : DEFAULT_PREFS.displayName,
    slogan: sanitizeSlogan(p.slogan),
    theme: VALID_THEMES.has(p.theme) ? p.theme : DEFAULT_PREFS.theme,
    customAccent: typeof p.customAccent === 'string' && HEX_COLOR_RE.test(p.customAccent) ? p.customAccent : '',
    font: VALID_FONTS.has(p.font) ? p.font : DEFAULT_PREFS.font,
    auraEnabled: p.auraEnabled !== undefined ? Boolean(p.auraEnabled) : DEFAULT_PREFS.auraEnabled,
    visualizerEnabled: p.visualizerEnabled !== undefined ? Boolean(p.visualizerEnabled) : DEFAULT_PREFS.visualizerEnabled,
    streamFormat: VALID_FORMATS.has(p.streamFormat) ? p.streamFormat : DEFAULT_PREFS.streamFormat,
    mp3Bitrate: VALID_BITRATES.has(bitrate) ? bitrate : DEFAULT_PREFS.mp3Bitrate,
    eqPreset: VALID_EQ.has(p.eqPreset) ? p.eqPreset : DEFAULT_PREFS.eqPreset,
    normalizeAudio: Boolean(p.normalizeAudio),
    autoplay: p.autoplay !== undefined ? Boolean(p.autoplay) : DEFAULT_PREFS.autoplay,
    volume: Number.isFinite(vol) ? Math.max(0, Math.min(1, vol)) : DEFAULT_PREFS.volume,
    muted: Boolean(p.muted),
    vibes: Array.isArray(p.vibes)
      ? p.vibes.map((v) => String(v || '').trim().slice(0, 40)).filter(Boolean).slice(0, 16)
      : [...DEFAULT_PREFS.vibes],
  };
}

export function sanitizeTrack(track) {
  if (!track || typeof track !== 'object' || typeof track.id !== 'string' || !track.id.trim()) {
    return null;
  }
  const artistName = String(track.artist || 'Unknown Artist');
  const artistDetails = Array.isArray(track.artistDetails) && track.artistDetails.length > 0
    ? track.artistDetails
        .filter((a) => a && typeof a.name === 'string' && a.name.trim())
        .map((a) => ({
          name: a.name.trim(),
          id: typeof a.id === 'string' ? a.id.trim() : '',
        }))
    : [{ name: artistName, id: typeof track.artistId === 'string' ? track.artistId.trim() : '' }];

  return {
    id: track.id.trim(),
    title: String(track.title || 'Untitled'),
    artist: artistName,
    artistId: typeof track.artistId === 'string' ? track.artistId.trim() : (artistDetails.find((a) => a.id)?.id || ''),
    artistDetails,
    album: String(track.album || ''),
    albumId: typeof track.albumId === 'string' ? track.albumId.trim() : '',
    durationSeconds: Number(track.durationSeconds) || 0,
    durationText: String(track.durationText || ''),
    thumbnail: String(track.thumbnail || ''),
    highResThumbnail: String(track.highResThumbnail || track.thumbnail || ''),
    type: String(track.type || 'song'),
  };
}

export function sanitizeAlbum(album) {
  if (!album || typeof album !== 'object' || typeof album.id !== 'string' || !album.id.trim()) {
    return null;
  }
  return {
    id: album.id.trim(),
    title: String(album.title || 'Album').trim().slice(0, 120),
    artist: String(album.artist || '').trim().slice(0, 120),
    subtitle: String(album.subtitle || '').trim().slice(0, 120),
    thumbnail: String(album.thumbnail || '').trim(),
  };
}

function sanitizePlaylist(pl) {
  if (!pl || typeof pl !== 'object' || typeof pl.name !== 'string') return null;
  const tracks = Array.isArray(pl.tracks) ? pl.tracks.map(sanitizeTrack).filter(Boolean) : [];
  return {
    id: typeof pl.id === 'string' && pl.id.trim() ? pl.id.trim() : `pl_${Date.now()}`,
    name: pl.name.trim().slice(0, 80) || 'Playlist',
    tracks,
  };
}

const defaultState = () => ({
  prefs: { ...DEFAULT_PREFS },
  likes: [],
  savedAlbums: [],
  playlists: [],
  history: [],
  skippedIds: [],
  queue: [],
  currentIndex: -1,
  shuffle: false,
  repeat: 'off', // 'off' | 'all' | 'one'
  lastPosition: 0,
});

function migrateLegacyPrefs(rawPrefs) {
  const base = sanitizePrefs(rawPrefs);
  if (rawPrefs && rawPrefs.uiVersion === CURRENT_UI_VERSION) {
    return base;
  }
  return {
    ...base,
    uiVersion: CURRENT_UI_VERSION,
    language: DEFAULT_PREFS.language,
    displayName: rawPrefs?.displayName === 'Bạn' ? DEFAULT_PREFS.displayName : base.displayName,
    slogan: sanitizeSlogan(rawPrefs?.slogan),
    theme: DEFAULT_PREFS.theme,
    customAccent: '',
    font: DEFAULT_PREFS.font,
    streamFormat: DEFAULT_PREFS.streamFormat,
    mp3Bitrate: DEFAULT_PREFS.mp3Bitrate,
  };
}

function loadPersisted() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return defaultState();
    const parsed = JSON.parse(raw);
    const base = defaultState();
    const queue = Array.isArray(parsed.queue) ? parsed.queue.map(sanitizeTrack).filter(Boolean) : [];
    const rawIdx = typeof parsed.currentIndex === 'number' ? parsed.currentIndex : -1;
    const currentIndex = queue.length === 0 ? -1 : Math.max(-1, Math.min(rawIdx, queue.length - 1));
    return {
      ...base,
      prefs: migrateLegacyPrefs(parsed.prefs),
      likes: Array.isArray(parsed.likes) ? parsed.likes.map(sanitizeTrack).filter(Boolean) : [],
      savedAlbums: Array.isArray(parsed.savedAlbums) ? parsed.savedAlbums.map(sanitizeAlbum).filter(Boolean) : [],
      playlists: Array.isArray(parsed.playlists) ? parsed.playlists.map(sanitizePlaylist).filter(Boolean) : [],
      history: Array.isArray(parsed.history) ? parsed.history.map(sanitizeTrack).filter(Boolean) : [],
      skippedIds: Array.isArray(parsed.skippedIds) ? parsed.skippedIds.filter((s) => typeof s === 'string') : [],
      queue,
      currentIndex,
      shuffle: Boolean(parsed.shuffle),
      repeat: ['off', 'all', 'one'].includes(parsed.repeat) ? parsed.repeat : 'off',
      lastPosition: Number(parsed.lastPosition) || 0,
    };
  } catch {
    return defaultState();
  }
}

export const store = loadPersisted();

let saveTimer = null;
export function persistState(immediate = false) {
  const write = () => {
    try {
      const payload = {
        prefs: store.prefs,
        likes: store.likes.slice(0, 300),
        savedAlbums: store.savedAlbums.slice(0, 100),
        playlists: store.playlists.slice(0, 50),
        history: store.history.slice(0, 100),
        skippedIds: store.skippedIds.slice(0, 40),
        queue: store.queue.slice(0, 80),
        currentIndex: store.currentIndex,
        shuffle: store.shuffle,
        repeat: store.repeat,
        lastPosition: store.lastPosition,
      };
      localStorage.setItem(STORAGE_KEY, JSON.stringify(payload));
    } catch {
      // Ignore quota errors
    }
  };

  if (immediate) {
    if (saveTimer) clearTimeout(saveTimer);
    write();
    return;
  }
  if (saveTimer) clearTimeout(saveTimer);
  saveTimer = setTimeout(write, 250);
}

export function getCurrentTrack() {
  if (store.currentIndex < 0 || store.currentIndex >= store.queue.length) {
    return null;
  }
  return store.queue[store.currentIndex];
}

export function isLiked(videoId) {
  return store.likes.some((t) => t.id === videoId);
}

export function toggleLike(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return false;
  const idx = store.likes.findIndex((t) => t.id === clean.id);
  if (idx >= 0) {
    store.likes.splice(idx, 1);
    persistState(true);
    return false;
  }
  store.likes.unshift(clean);
  persistState(true);
  return true;
}

export function isAlbumSaved(albumId) {
  if (!albumId) return false;
  return store.savedAlbums.some((a) => a.id === albumId);
}

export function toggleSaveAlbum(album) {
  const clean = sanitizeAlbum(album);
  if (!clean) return false;
  const idx = store.savedAlbums.findIndex((a) => a.id === clean.id);
  if (idx >= 0) {
    store.savedAlbums.splice(idx, 1);
    persistState(true);
    return false;
  }
  store.savedAlbums.unshift(clean);
  persistState(true);
  return true;
}

export function recordHistory(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return;
  store.history = [clean, ...store.history.filter((t) => t.id !== clean.id)].slice(0, 80);
  store.skippedIds = store.skippedIds.filter((id) => id !== clean.id);
  persistState();
}

export function recordSkip(videoId) {
  if (!videoId) return;
  store.skippedIds = [videoId, ...store.skippedIds.filter((id) => id !== videoId)].slice(0, 40);
  persistState();
}

export function exportPersonalData() {
  return JSON.stringify(
    {
      version: 3,
      exportedAt: new Date().toISOString(),
      prefs: store.prefs,
      likes: store.likes,
      savedAlbums: store.savedAlbums,
      playlists: store.playlists,
      history: store.history,
    },
    null,
    2
  );
}

export function importPersonalData(jsonText) {
  const parsed = JSON.parse(jsonText);
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error('Invalid JSON backup data');
  }
  if (parsed.prefs && typeof parsed.prefs === 'object') {
    store.prefs = sanitizePrefs(parsed.prefs);
  }
  if (Array.isArray(parsed.likes)) {
    store.likes = parsed.likes.map(sanitizeTrack).filter(Boolean).slice(0, 300);
  }
  if (Array.isArray(parsed.savedAlbums)) {
    store.savedAlbums = parsed.savedAlbums.map(sanitizeAlbum).filter(Boolean).slice(0, 100);
  }
  if (Array.isArray(parsed.playlists)) {
    store.playlists = parsed.playlists.map(sanitizePlaylist).filter(Boolean).slice(0, 50);
  }
  if (Array.isArray(parsed.history)) {
    store.history = parsed.history.map(sanitizeTrack).filter(Boolean).slice(0, 100);
  }
  persistState(true);
}
