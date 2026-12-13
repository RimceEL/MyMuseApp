const state = {
  baseUrl:
    typeof window !== 'undefined' &&
    !window.__TAURI__ &&
    (window.location.protocol === 'file:' || (window.location.port && window.location.port !== '3000'))
      ? 'http://localhost:3000'
      : '',
  token: '',
};

export function isTauriDesktop() {
  return typeof window !== 'undefined' && Boolean(window.__TAURI__?.core?.invoke);
}

export function initDesktopApi({ baseUrl, token }) {
  if (typeof baseUrl === 'string') {
    state.baseUrl = baseUrl.replace(/\/$/, '');
  }
  if (typeof token === 'string') {
    state.token = token;
  }
}

export function getApiState() {
  return { ...state };
}

export async function invokeTauri(cmd, args = {}) {
  if (!isTauriDesktop()) {
    throw new Error('Not running in Tauri desktop environment');
  }
  return window.__TAURI__.core.invoke(cmd, args);
}

export async function listenTauri(eventName, handler) {
  if (!window.__TAURI__?.event?.listen) {
    return () => {};
  }
  return window.__TAURI__.event.listen(eventName, handler);
}

async function requestJson(path, options = {}) {
  const headers = new Headers(options.headers || {});
  if (state.token) {
    headers.set('X-MyMuse-Token', state.token);
  }
  const res = await fetch(`${state.baseUrl}${path}`, {
    ...options,
    headers,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    throw new Error(data.error || `HTTP ${res.status}`);
  }
  return data;
}

export async function searchMusic(query, type = 'all', { cursor = '', signal } = {}) {
  const params = new URLSearchParams({ q: query, type });
  if (cursor) params.set('cursor', cursor);
  const data = await requestJson(`/api/search?${params.toString()}`, { signal });
  return {
    tracks: data.tracks || [],
    nextCursor: data.nextCursor || null,
    hasMore: Boolean(data.hasMore),
  };
}

export async function fetchArtist({ id = '', name = '', cursor = '', signal } = {}) {
  const params = new URLSearchParams();
  if (id) params.set('id', id);
  if (name) params.set('name', name);
  if (cursor) params.set('cursor', cursor);
  return requestJson(`/api/artist?${params.toString()}`, { signal });
}

export async function fetchAlbum({ id = '', signal } = {}) {
  const params = new URLSearchParams();
  if (id) params.set('id', id);
  return requestJson(`/api/album?${params.toString()}`, { signal });
}

export async function fetchSuggestions(query, signal) {
  const params = new URLSearchParams({ q: query });
  const data = await requestJson(`/api/suggestions?${params.toString()}`, { signal });
  return data.suggestions || [];
}

export async function fetchExplore({
  history = [],
  likes = [],
  vibes = [],
  skippedIds = [],
  recentShownIds = [],
  refresh = false,
  cursor = '',
  signal,
} = {}) {
  const data = await requestJson('/api/explore', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    signal,
    body: JSON.stringify({
      history: history.slice(0, 60),
      likes: likes.slice(0, 60),
      vibes: vibes.slice(0, 24),
      skippedIds: skippedIds.slice(0, 80),
      recentShownIds: recentShownIds.slice(0, 120),
      refresh: Boolean(refresh),
      cursor,
    }),
  });
  return {
    tracks: data.tracks || [],
    nextCursor: data.nextCursor || null,
    hasMore: Boolean(data.hasMore),
  };
}

export async function fetchSmartRecommendations({
  history = [],
  likes = [],
  followedArtists = [],
  vibes = [],
  customTopics = [],
  hiddenTopics = [],
  skippedIds = [],
  recentShownIds = [],
  playStats = {},
  refresh = false,
  fast = false,
  limit = 18,
  signal,
} = {}) {
  const compactTrack = (t) => ({
    id: t.id,
    title: t.title,
    artist: t.artist,
    album: t.album || '',
    playCount: playStats?.[t.id]?.count || 1,
  });
  return requestJson('/api/recommendations', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    signal,
    body: JSON.stringify({
      history: history.slice(0, 80).map(compactTrack),
      likes: likes.slice(0, 80).map(compactTrack),
      followedArtists: followedArtists.slice(0, 80).map((a) => ({ id: a.id || '', name: a.name || '' })),
      vibes: vibes.slice(0, 24),
      customTopics: customTopics.slice(0, 48),
      hiddenTopics: hiddenTopics.slice(0, 64),
      skippedIds: skippedIds.slice(0, 80),
      recentShownIds: recentShownIds.slice(0, 120),
      refresh: Boolean(refresh),
      fast: Boolean(fast),
      limit,
    }),
  });
}

export async function fetchMoreRecommendations({ cursor = '', limit = 12, signal } = {}) {
  if (!cursor) return { tracks: [], nextCursor: null, hasMore: false };
  return requestJson('/api/recommendations/more', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    signal,
    body: JSON.stringify({ cursor, limit }),
  });
}

export async function fetchMoreHomeSections({ cursor = '', refresh = false, signal } = {}) {
  const params = new URLSearchParams();
  if (cursor) params.set('cursor', cursor);
  if (refresh) params.set('refresh', '1');
  return requestJson(`/api/home-sections?${params.toString()}`, { signal });
}

export async function fetchTopicsCatalog({ offset = 0, excludeIds = [], hiddenTopics = [], signal } = {}) {
  const params = new URLSearchParams({ offset: String(offset) });
  if (excludeIds.length > 0) params.set('exclude', excludeIds.slice(0, 100).join(','));
  if (hiddenTopics.length > 0) params.set('hidden', hiddenTopics.slice(0, 100).join(','));
  return requestJson(`/api/topics/catalog?${params.toString()}`, { signal });
}

export async function fetchTopicTracks({
  id = '',
  query = '',
  params: browseParams = '',
  cursor = '',
  skippedIds = [],
  refresh = false,
  signal,
} = {}) {
  const qs = new URLSearchParams();
  if (id) qs.set('id', id);
  if (query) qs.set('q', query);
  if (browseParams) qs.set('params', browseParams);
  if (cursor) qs.set('cursor', cursor);
  if (skippedIds.length > 0) qs.set('skipped', skippedIds.slice(0, 80).join(','));
  if (refresh) qs.set('refresh', '1');
  return requestJson(`/api/topic?${qs.toString()}`, { signal });
}

export async function fetchPlaylistPage({ id = '', cursor = '', signal } = {}) {
  const params = new URLSearchParams();
  if (id) params.set('id', id);
  if (cursor) params.set('cursor', cursor);
  return requestJson(`/api/playlist?${params.toString()}`, { signal });
}

export async function fetchYouTubeStatus() {
  if (isTauriDesktop()) {
    return invokeTauri('get_youtube_auth_status');
  }
  return requestJson('/api/youtube/status');
}

export async function syncYouTubeData() {
  return requestJson('/api/youtube/sync', { method: 'POST' });
}

export async function openYouTubeLoginNative() {
  return invokeTauri('open_youtube_login');
}

export async function completeYouTubeLoginNative() {
  return invokeTauri('complete_youtube_login');
}

export async function importYouTubeCookiesNative(rawCookies) {
  return invokeTauri('import_youtube_cookies', { rawCookies });
}

export async function logoutYouTubeNative() {
  return invokeTauri('logout_youtube');
}

export async function fetchMoreHits({ cursor = '', signal } = {}) {
  if (!cursor) return { tracks: [], nextCursor: null, hasMore: false };
  const params = new URLSearchParams({ cursor });
  return requestJson(`/api/hits?${params.toString()}`, { signal });
}

export async function fetchMoreArtistsForYou({ cursor = '', signal } = {}) {
  if (!cursor) return { artists: [], nextCursor: null, hasMore: false };
  const params = new URLSearchParams({ cursor });
  return requestJson(`/api/artists-for-you?${params.toString()}`, { signal });
}

export async function fetchUpNext(videoId, excludeIds = [], skippedIds = [], limit = 25, { signal } = {}) {
  const params = new URLSearchParams({
    exclude: excludeIds.slice(0, 60).join(','),
    skipped: skippedIds.slice(0, 40).join(','),
    limit: String(limit),
  });
  const data = await requestJson(`/api/upnext/${encodeURIComponent(videoId)}?${params.toString()}`, { signal });
  return data.tracks || [];
}

export async function fetchLyrics(videoId, { signal } = {}) {
  return requestJson(`/api/lyrics/${encodeURIComponent(videoId)}`, { signal });
}

export async function fetchTrackStreamInfo(track, format = 'aac') {
  const params = new URLSearchParams({ format });
  if (track.title) params.set('title', track.title);
  if (track.artist) params.set('artist', track.artist);
  if (track.durationSeconds) params.set('duration', String(track.durationSeconds));
  return requestJson(`/api/track/${encodeURIComponent(track.id)}?${params.toString()}`);
}

export async function fetchPipelineStats() {
  return requestJson('/api/pipeline/stats');
}

export async function clearServerCache() {
  return requestJson('/api/cache/clear', { method: 'POST' });
}

export function prefetchTracks(fullTracks = [], format = 'aac', resolveTracks = []) {
  const fullList = (Array.isArray(fullTracks) ? fullTracks : [fullTracks]).filter((t) => t?.id).slice(0, 3);
  const resolveList = (Array.isArray(resolveTracks) ? resolveTracks : []).filter((t) => t?.id).slice(0, 5);
  if (fullList.length === 0 && resolveList.length === 0) return Promise.resolve();

  const hints = {};
  for (const t of [...fullList, ...resolveList]) {
    hints[t.id] = {
      title: t.title,
      artist: t.artist,
      durationSeconds: t.durationSeconds,
    };
  }

  const headers = { 'Content-Type': 'application/json' };
  if (state.token) {
    headers['X-MyMuse-Token'] = state.token;
  }

  return fetch(`${state.baseUrl}/api/prefetch`, {
    method: 'POST',
    headers,
    body: JSON.stringify({
      ids: fullList.map((t) => t.id),
      resolveIds: resolveList.map((t) => t.id),
      format,
      hints,
    }),
  }).catch(() => {});
}

export function buildStreamUrl(track, format = 'aac', { reload = false } = {}) {
  const params = new URLSearchParams({ format });
  if (track.title) params.set('title', track.title);
  if (track.artist) params.set('artist', track.artist);
  if (track.durationSeconds) params.set('duration', String(track.durationSeconds));
  if (reload) {
    params.set('reload', '1');
    params.set('t', String(Date.now()));
  }
  if (state.token) params.set('token', state.token);
  return `${state.baseUrl}/api/stream/${encodeURIComponent(track.id)}?${params.toString()}`;
}

export function buildMp3DownloadUrl(track, bitrate = 320) {
  const params = new URLSearchParams({ bitrate: String(bitrate) });
  if (track.title) params.set('title', track.title);
  if (track.artist) params.set('artist', track.artist);
  if (track.album) params.set('album', track.album);
  if (track.highResThumbnail || track.thumbnail) {
    params.set('thumbnail', track.highResThumbnail || track.thumbnail);
  }
  if (state.token) params.set('token', state.token);
  return `${state.baseUrl}/api/download/${encodeURIComponent(track.id)}?${params.toString()}`;
}

export function buildArtworkProxyUrl(rawUrl) {
  if (!rawUrl) return '';
  if (rawUrl.includes('/api/artwork?')) return rawUrl;
  const params = new URLSearchParams({ url: rawUrl });
  if (state.token) params.set('token', state.token);
  return `${state.baseUrl}/api/artwork?${params.toString()}`;
}

export async function saveMp3Native(track, bitrate = 320) {
  return invokeTauri('save_mp3_to_downloads', {
    videoId: track.id,
    bitrate: Number(bitrate) || 320,
    title: track.title || null,
    artist: track.artist || null,
    album: track.album || null,
    thumbnail: track.highResThumbnail || track.thumbnail || null,
  });
}

export async function exportProfileNative(jsonText, defaultFilename) {
  if (!window.__TAURI__?.dialog?.save) {
    return false;
  }
  const selectedPath = await window.__TAURI__.dialog.save({
    defaultPath: defaultFilename,
    filters: [{ name: 'JSON', extensions: ['json'] }],
  });
  if (!selectedPath) return 'cancelled';
  await invokeTauri('save_text_file', { path: selectedPath, content: jsonText });
  return true;
}

export async function openDownloadsFolderNative() {
  return invokeTauri('open_downloads_folder');
}

export async function getRuntimeDiagnostics() {
  return invokeTauri('get_runtime_diagnostics');
}

export async function checkYtdlpUpdateNow() {
  return invokeTauri('check_ytdlp_update_now');
}
