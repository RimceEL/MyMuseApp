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
  customTopics: [],
  hiddenTopics: [],
};

function sanitizeSlogan(raw) {
  if (typeof raw !== 'string') return DEFAULT_PREFS.slogan;
  const trimmed = raw.trim().slice(0, 120);
  if (!trimmed || LEGACY_SLOGANS.has(trimmed) || /youtube/i.test(trimmed)) {
    return DEFAULT_PREFS.slogan;
  }
  return trimmed;
}

function sanitizeTagList(rawList, fallback = [], maxItems = 32) {
  if (!Array.isArray(rawList)) return [...fallback];
  const seen = new Set();
  const out = [];
  for (const item of rawList) {
    const clean = String(item || '').trim().slice(0, 40);
    if (!clean) continue;
    const key = clean.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(clean);
    if (out.length >= maxItems) break;
  }
  return out;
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
    vibes: sanitizeTagList(p.vibes, DEFAULT_PREFS.vibes, 32),
    customTopics: sanitizeTagList(p.customTopics, [], 32),
    hiddenTopics: sanitizeTagList(p.hiddenTopics, [], 64),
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

  const out = {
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
  if (track.ytSynced) out.ytSynced = true;
  return out;
}

export function sanitizeAlbum(album) {
  if (!album || typeof album !== 'object' || typeof album.id !== 'string' || !album.id.trim()) {
    return null;
  }
  const out = {
    id: album.id.trim(),
    title: String(album.title || 'Album').trim().slice(0, 120),
    artist: String(album.artist || '').trim().slice(0, 120),
    subtitle: String(album.subtitle || '').trim().slice(0, 120),
    thumbnail: String(album.thumbnail || '').trim(),
  };
  if (album.ytSynced) out.ytSynced = true;
  return out;
}

export function sanitizeArtist(artist) {
  if (!artist || typeof artist !== 'object') return null;
  const name = String(artist.name || '').trim().slice(0, 120);
  const id = typeof artist.id === 'string' ? artist.id.trim().slice(0, 64) : '';
  if (!name && !id) return null;
  const out = {
    id,
    name: name || 'Artist',
    thumbnail: String(artist.thumbnail || '').trim(),
    subscribers: String(artist.subscribers || '').trim().slice(0, 80),
  };
  if (artist.ytSynced) out.ytSynced = true;
  return out;
}

function sanitizePlayStats(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const entries = [];
  for (const [key, val] of Object.entries(raw)) {
    if (!val || typeof val !== 'object') continue;
    const track = sanitizeTrack(val.track || { ...val, id: key });
    if (!track) continue;
    const count = Math.max(1, Math.min(99999, Math.floor(Number(val.count) || 1)));
    const lastPlayedAt = Number(val.lastPlayedAt) || 0;
    entries.push([track.id, { track, count, lastPlayedAt }]);
  }
  entries.sort((a, b) => (b[1].count - a[1].count) || (b[1].lastPlayedAt - a[1].lastPlayedAt));
  return Object.fromEntries(entries.slice(0, 400));
}

function sanitizePlaylist(pl) {
  if (!pl || typeof pl !== 'object' || typeof pl.name !== 'string') return null;
  const isRemote = pl.source === 'youtube' && typeof pl.remoteId === 'string' && pl.remoteId.trim();
  const tracks = Array.isArray(pl.tracks) ? pl.tracks.map(sanitizeTrack).filter(Boolean) : [];
  const out = {
    id: typeof pl.id === 'string' && pl.id.trim() ? pl.id.trim() : `pl_${Date.now()}`,
    name: pl.name.trim().slice(0, 80) || 'Playlist',
    tracks,
  };
  if (isRemote) {
    out.source = 'youtube';
    out.remoteId = pl.remoteId.trim().slice(0, 128);
    if (typeof pl.subtitle === 'string' && pl.subtitle.trim()) {
      out.subtitle = pl.subtitle.trim().slice(0, 120);
    }
    if (typeof pl.thumbnail === 'string' && pl.thumbnail.trim()) {
      out.thumbnail = pl.thumbnail.trim();
    }
  }
  return out;
}

function sanitizeYtAccount(raw) {
  const a = raw && typeof raw === 'object' ? raw : {};
  return {
    signedIn: Boolean(a.signedIn),
    accountName: typeof a.accountName === 'string' ? a.accountName.trim().slice(0, 80) : '',
    accountHandle: typeof a.accountHandle === 'string' ? a.accountHandle.trim().slice(0, 80) : '',
    accountAvatar: typeof a.accountAvatar === 'string' ? a.accountAvatar.trim() : '',
    connectedAtMs: Number(a.connectedAtMs) || 0,
    lastSyncedAtMs: Number(a.lastSyncedAtMs) || 0,
  };
}

const defaultState = () => ({
  prefs: { ...DEFAULT_PREFS },
  ytAccount: sanitizeYtAccount(null),
  likes: [],
  savedAlbums: [],
  followedArtists: [],
  playlists: [],
  history: [],
  playStats: {},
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
    const ytAccount = sanitizeYtAccount(parsed.ytAccount);
    const queue = Array.isArray(parsed.queue) ? parsed.queue.map(sanitizeTrack).filter(Boolean) : [];
    const rawIdx = typeof parsed.currentIndex === 'number' ? parsed.currentIndex : -1;
    const currentIndex = queue.length === 0 ? -1 : Math.max(-1, Math.min(rawIdx, queue.length - 1));
    // When signed in to a synced YouTube account, skip hydrating stale local library JSON so account sync stays authoritative
    const skipLocalLibrary = ytAccount.signedIn;
    return {
      ...base,
      prefs: migrateLegacyPrefs(parsed.prefs),
      ytAccount,
      likes: skipLocalLibrary
        ? []
        : (Array.isArray(parsed.likes) ? parsed.likes.map(sanitizeTrack).filter(Boolean) : []),
      savedAlbums: skipLocalLibrary
        ? []
        : (Array.isArray(parsed.savedAlbums) ? parsed.savedAlbums.map(sanitizeAlbum).filter(Boolean) : []),
      followedArtists: skipLocalLibrary
        ? []
        : (Array.isArray(parsed.followedArtists) ? parsed.followedArtists.map(sanitizeArtist).filter(Boolean) : []),
      playlists: Array.isArray(parsed.playlists)
        ? parsed.playlists
            .map(sanitizePlaylist)
            .filter((pl) => pl && (!skipLocalLibrary || pl.source !== 'youtube'))
        : [],
      history: skipLocalLibrary
        ? []
        : (Array.isArray(parsed.history) ? parsed.history.map(sanitizeTrack).filter(Boolean) : []),
      playStats: skipLocalLibrary ? {} : sanitizePlayStats(parsed.playStats),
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
      const signedIn = Boolean(store.ytAccount?.signedIn);
      const compactPlaylists = store.playlists
        .slice(0, 200)
        .filter((pl) => !(signedIn && pl?.source === 'youtube'))
        .map((pl) => {
          if (pl?.source === 'youtube' && pl.remoteId) {
            return {
              id: pl.id,
              remoteId: pl.remoteId,
              source: 'youtube',
              name: pl.name,
              subtitle: pl.subtitle || '',
              thumbnail: pl.thumbnail || '',
              tracks: [],
            };
          }
          return pl;
        });
      const payload = {
        prefs: store.prefs,
        ytAccount: store.ytAccount,
        likes: signedIn ? [] : store.likes.slice(0, 1000),
        savedAlbums: signedIn ? [] : store.savedAlbums.slice(0, 400),
        followedArtists: signedIn ? [] : store.followedArtists.slice(0, 400),
        playlists: compactPlaylists,
        history: signedIn ? [] : store.history.slice(0, 500),
        playStats: signedIn ? {} : sanitizePlayStats(store.playStats),
        skippedIds: store.skippedIds.slice(0, 100),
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

function findFollowedArtistIndex(id = '', name = '') {
  const cleanId = String(id || '').trim();
  const cleanName = String(name || '').trim().toLowerCase();
  return store.followedArtists.findIndex((a) => {
    if (cleanId && a.id && a.id === cleanId) return true;
    if (cleanName && a.name.toLowerCase() === cleanName) {
      return !cleanId || !a.id || a.id === cleanId;
    }
    return false;
  });
}

export function isArtistFollowed(id = '', name = '') {
  return findFollowedArtistIndex(id, name) >= 0;
}

export function toggleFollowArtist(artist) {
  const clean = sanitizeArtist(artist);
  if (!clean) return false;
  const idx = findFollowedArtistIndex(clean.id, clean.name);
  if (idx >= 0) {
    store.followedArtists.splice(idx, 1);
    persistState(true);
    return false;
  }
  store.followedArtists.unshift(clean);
  persistState(true);
  return true;
}

export function syncFollowedArtistMeta(artist) {
  const clean = sanitizeArtist(artist);
  if (!clean) return null;
  const idx = findFollowedArtistIndex(clean.id, clean.name);
  if (idx < 0) return null;
  const cur = store.followedArtists[idx];
  const next = {
    id: clean.id || cur.id,
    name: clean.name || cur.name,
    thumbnail: clean.thumbnail || cur.thumbnail,
    subscribers: clean.subscribers || cur.subscribers,
  };
  if (
    next.id !== cur.id ||
    next.name !== cur.name ||
    next.thumbnail !== cur.thumbnail ||
    next.subscribers !== cur.subscribers
  ) {
    store.followedArtists[idx] = next;
    persistState();
    return next;
  }
  return null;
}

export function getListenAgainTracks(limit = 10, { randomize = false } = {}) {
  const skipped = new Set(store.skippedIds || []);
  const stats = Object.values(store.playStats || {})
    .filter((e) => e?.track?.id && !skipped.has(e.track.id));

  if (randomize && stats.length > 0) {
    const now = Date.now();
    const weighted = stats
      .map((e) => {
        const ageHours = Math.max(0, (now - (e.lastPlayedAt || 0)) / 3_600_000);
        const recencyBoost = 1 + Math.max(0, 1 - ageHours / 336); // mild recency weight over 14 days
        const countFactor = Math.max(1, e.count >= 2 ? e.count : 0.75);
        const w = countFactor * recencyBoost;
        const key = Math.log(Math.max(1e-6, Math.random())) / w;
        return { entry: e, key };
      })
      .sort((a, b) => b.key - a.key);
    const out = [];
    const seen = new Set();
    for (const { entry } of weighted) {
      if (seen.has(entry.track.id)) continue;
      seen.add(entry.track.id);
      out.push({ ...entry.track, _playCount: entry.count });
      if (out.length >= limit) return out;
    }
    if (out.length >= Math.min(limit, 6)) return out;
  }

  stats.sort((a, b) => (b.count - a.count) || (b.lastPlayedAt - a.lastPlayedAt));

  const replayed = stats.filter((e) => e.count >= 2);
  const out = [];
  const seen = new Set();

  for (const entry of replayed) {
    if (seen.has(entry.track.id)) continue;
    seen.add(entry.track.id);
    out.push({ ...entry.track, _playCount: entry.count });
    if (out.length >= limit) return out;
  }

  // Graceful fallback on day-1 before songs reach >= 2 plays:
  // prioritize liked tracks that were also played, then favorites/history
  if (out.length < 6) {
    const historyIds = new Set(store.history.map((t) => t.id));
    const singlePlays = stats.filter((e) => e.count === 1);
    const likedAndPlayed = store.likes.filter((t) => historyIds.has(t.id));
    for (const t of likedAndPlayed) {
      if (skipped.has(t.id) || seen.has(t.id)) continue;
      seen.add(t.id);
      const count = store.playStats?.[t.id]?.count || 0;
      out.push({ ...t, _playCount: count });
      if (out.length >= Math.min(limit, 6)) return out;
    }
    for (const t of store.likes) {
      if (skipped.has(t.id) || seen.has(t.id)) continue;
      seen.add(t.id);
      const count = store.playStats?.[t.id]?.count || 0;
      out.push({ ...t, _playCount: count });
      if (out.length >= Math.min(limit, 6)) return out;
    }
    if (out.length === 0 && (singlePlays.length >= 2 || store.history.length >= 3)) {
      const pool = singlePlays.length > 0 ? singlePlays.map((e) => e.track) : store.history;
      for (const t of pool) {
        if (skipped.has(t.id) || seen.has(t.id)) continue;
        seen.add(t.id);
        out.push({ ...t, _playCount: store.playStats?.[t.id]?.count || 1 });
        if (out.length >= Math.min(limit, 6)) break;
      }
    }
  }
  return out;
}

export function setYouTubeAccountStatus(status) {
  store.ytAccount = sanitizeYtAccount(status);
  persistState(true);
  return store.ytAccount;
}

export function mergeYouTubeSyncData(syncResult) {
  if (!syncResult || typeof syncResult !== 'object') {
    return { likesCount: 0, historyCount: 0, artistsCount: 0, albumsCount: 0, playlistsCount: 0 };
  }
  if (syncResult.account) {
    store.ytAccount = sanitizeYtAccount(syncResult.account);
  }

  // Drop prior synced snapshots so live YouTube data always takes priority without stale JSON accumulation
  const localOnlyLikes = store.likes.filter((t) => !t?.ytSynced);
  const localOnlyHist = store.history.filter((t) => !t?.ytSynced);
  const localOnlyArtists = store.followedArtists.filter((a) => !a?.ytSynced);
  const localOnlyAlbums = store.savedAlbums.filter((a) => !a?.ytSynced);
  for (const [id, entry] of Object.entries(store.playStats || {})) {
    if (entry?.track?.ytSynced) {
      delete store.playStats[id];
    }
  }

  // Synced liked tracks prioritized first
  const incomingLikes = (Array.isArray(syncResult.likes) ? syncResult.likes : [])
    .map((t) => sanitizeTrack({ ...t, ytSynced: true }))
    .filter(Boolean);
  const seenLikeIds = new Set(incomingLikes.map((t) => t.id));
  const mergedLikesList = [...incomingLikes];
  for (const t of localOnlyLikes) {
    if (!seenLikeIds.has(t.id)) {
      seenLikeIds.add(t.id);
      mergedLikesList.push(t);
    }
  }
  store.likes = mergedLikesList.slice(0, 1000);

  // Synced listening history prioritized + seed lightweight playStats
  const incomingHist = (Array.isArray(syncResult.history) ? syncResult.history : [])
    .map((t) => sanitizeTrack({ ...t, ytSynced: true }))
    .filter(Boolean);
  if (!store.playStats || typeof store.playStats !== 'object') {
    store.playStats = {};
  }
  const now = Date.now();
  const seenHistIds = new Set();
  const mergedHistList = [];
  for (const [idx, t] of incomingHist.entries()) {
    if (!store.playStats[t.id]) {
      store.playStats[t.id] = {
        track: t,
        count: idx < 12 ? 2 : 1,
        lastPlayedAt: now - idx * 60_000,
      };
    }
    if (!seenHistIds.has(t.id)) {
      seenHistIds.add(t.id);
      mergedHistList.push(t);
    }
  }
  for (const t of localOnlyHist) {
    if (!seenHistIds.has(t.id)) {
      seenHistIds.add(t.id);
      mergedHistList.push(t);
    }
  }
  store.history = mergedHistList.slice(0, 500);

  // Synced library / followed artists prioritized
  const incomingArtists = (Array.isArray(syncResult.followedArtists) ? syncResult.followedArtists : [])
    .map((a) => sanitizeArtist({ ...a, ytSynced: true }))
    .filter(Boolean);
  store.followedArtists = [];
  for (const ar of [...incomingArtists, ...localOnlyArtists]) {
    if (findFollowedArtistIndex(ar.id, ar.name) < 0) {
      store.followedArtists.push(ar);
    }
  }
  store.followedArtists = store.followedArtists.slice(0, 400);

  // Synced saved albums prioritized
  const incomingAlbums = (Array.isArray(syncResult.savedAlbums) ? syncResult.savedAlbums : [])
    .map((a) => sanitizeAlbum({ ...a, ytSynced: true }))
    .filter(Boolean);
  const seenAlbumIds = new Set(incomingAlbums.map((a) => a.id));
  const mergedAlbumsList = [...incomingAlbums];
  for (const al of localOnlyAlbums) {
    if (!seenAlbumIds.has(al.id)) {
      seenAlbumIds.add(al.id);
      mergedAlbumsList.push(al);
    }
  }
  store.savedAlbums = mergedAlbumsList.slice(0, 400);

  // Remote library playlists prioritized lazily (tracks fetched only when opened or played)
  const localPlaylists = store.playlists.filter((p) => p?.source !== 'youtube');
  const prevRemoteByRemoteId = new Map(
    store.playlists
      .filter((p) => p?.source === 'youtube' && p.remoteId)
      .map((p) => [p.remoteId, p])
  );
  const remotePlaylists = [];
  const seenPlIds = new Set();
  for (const pl of Array.isArray(syncResult.playlists) ? syncResult.playlists : []) {
    const remoteId = String(pl?.id || '').trim();
    const title = String(pl?.title || pl?.name || '').trim();
    if (!remoteId || !title || seenPlIds.has(remoteId)) continue;
    seenPlIds.add(remoteId);
    const prev = prevRemoteByRemoteId.get(remoteId);
    remotePlaylists.push({
      id: `ytpl_${remoteId}`,
      remoteId,
      source: 'youtube',
      name: title.slice(0, 80),
      subtitle: String(pl?.subtitle || '').trim().slice(0, 120),
      thumbnail: String(pl?.highResThumbnail || pl?.thumbnail || '').trim(),
      tracks: Array.isArray(prev?.tracks) ? prev.tracks : [],
    });
  }
  store.playlists = [...remotePlaylists, ...localPlaylists].slice(0, 200);

  persistState(true);
  return {
    likesCount: incomingLikes.length,
    historyCount: incomingHist.length,
    artistsCount: incomingArtists.length,
    albumsCount: incomingAlbums.length,
    playlistsCount: remotePlaylists.length,
  };
}

export function clearYouTubeSyncDataOnLogout() {
  store.ytAccount = sanitizeYtAccount(null);
  store.playlists = store.playlists.filter((pl) => pl?.source !== 'youtube');
  store.likes = store.likes.filter((t) => !t?.ytSynced);
  store.history = store.history.filter((t) => !t?.ytSynced);
  store.savedAlbums = store.savedAlbums.filter((a) => !a?.ytSynced);
  store.followedArtists = store.followedArtists.filter((a) => !a?.ytSynced);
  for (const [id, entry] of Object.entries(store.playStats || {})) {
    if (entry?.track?.ytSynced) {
      delete store.playStats[id];
    }
  }
  persistState(true);
}

export function recordHistory(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return;
  store.history = [clean, ...store.history.filter((t) => t.id !== clean.id)].slice(0, 500);
  if (!store.playStats || typeof store.playStats !== 'object') {
    store.playStats = {};
  }
  const prev = store.playStats[clean.id];
  store.playStats[clean.id] = {
    track: clean,
    count: Math.min(99999, (prev?.count || 0) + 1),
    lastPlayedAt: Date.now(),
  };
  store.skippedIds = store.skippedIds.filter((id) => id !== clean.id);
  persistState();
}

export function recordSkip(videoId) {
  if (!videoId) return;
  store.skippedIds = [videoId, ...store.skippedIds.filter((id) => id !== videoId)].slice(0, 100);
  const stat = store.playStats?.[videoId];
  if (stat && Date.now() - (stat.lastPlayedAt || 0) < 25000) {
    if (stat.count > 1) {
      stat.count -= 1;
    } else {
      delete store.playStats[videoId];
    }
  }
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
      followedArtists: store.followedArtists,
      playlists: store.playlists,
      history: store.history,
      playStats: store.playStats,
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
    store.likes = parsed.likes.map(sanitizeTrack).filter(Boolean).slice(0, 1000);
  }
  if (Array.isArray(parsed.savedAlbums)) {
    store.savedAlbums = parsed.savedAlbums.map(sanitizeAlbum).filter(Boolean).slice(0, 400);
  }
  if (Array.isArray(parsed.followedArtists)) {
    store.followedArtists = parsed.followedArtists.map(sanitizeArtist).filter(Boolean).slice(0, 400);
  }
  if (Array.isArray(parsed.playlists)) {
    store.playlists = parsed.playlists.map(sanitizePlaylist).filter(Boolean).slice(0, 200);
  }
  if (Array.isArray(parsed.history)) {
    store.history = parsed.history.map(sanitizeTrack).filter(Boolean).slice(0, 500);
  }
  if (parsed.playStats && typeof parsed.playStats === 'object') {
    store.playStats = sanitizePlayStats(parsed.playStats);
  }
  persistState(true);
}
