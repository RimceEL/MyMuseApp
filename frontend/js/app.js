import {
  store,
  DEFAULT_PREFS,
  persistState,
  getCurrentTrack,
  isLiked,
  toggleLike,
  isAlbumSaved,
  toggleSaveAlbum,
  isArtistFollowed,
  toggleFollowArtist,
  syncFollowedArtistMeta,
  getListenAgainTracks,
  recordHistory,
  recordSkip,
  sanitizeTrack,
  setYouTubeAccountStatus,
  mergeYouTubeSyncData,
  clearYouTubeSyncDataOnLogout,
  exportPersonalData,
  importPersonalData,
} from './state.js';
import * as api from './api.js';
import { AudioEngine } from './audioEngine.js';
import { VisualizerController, applyDynamicCoverAura } from './visualizer.js';
import { createTranslator } from './i18n.js';

const FALLBACK_ART_URL = 'assets/art-fallback.svg';
const engine = new AudioEngine();
const t = createTranslator(() => store.prefs.language);

const els = {
  bootOverlay: document.getElementById('boot-overlay'),
  bootStatusText: document.getElementById('boot-status-text'),
  bootProgressFill: document.getElementById('boot-progress-fill'),

  appShell: document.getElementById('app-shell'),
  dynamicBg: document.getElementById('dynamic-bg'),
  dynamicBgA: document.getElementById('dynamic-bg-layer-a'),
  dynamicBgB: document.getElementById('dynamic-bg-layer-b'),
  ambientAura: document.getElementById('ambient-aura'),
  navBackBtn: document.getElementById('nav-back-btn'),
  brandBtn: document.getElementById('brand-btn'),
  breadcrumbLabel: document.getElementById('breadcrumb-label'),
  searchInput: document.getElementById('search-input'),
  searchClearBtn: document.getElementById('search-clear-btn'),
  searchFilterGroup: document.getElementById('search-filter-group'),
  suggestionsDropdown: document.getElementById('suggestions-dropdown'),
  filterPills: document.querySelectorAll('.filter-pill'),

  navHomeBtn: document.getElementById('nav-home-btn'),
  navExploreBtn: document.getElementById('nav-explore-btn'),
  ytAccountBtn: document.getElementById('yt-account-btn'),
  ytAccountAvatar: document.getElementById('yt-account-avatar'),
  ytAccountDot: document.getElementById('yt-account-dot'),
  ytAccountBtnLabel: document.getElementById('yt-account-btn-label'),
  navPersonalizeBtn: document.getElementById('nav-personalize-btn'),

  mainStage: document.getElementById('main-stage'),
  homeReloadOverlay: document.getElementById('home-reload-overlay'),
  homeView: document.getElementById('home-view'),
  resultsView: document.getElementById('results-view'),
  zenView: document.getElementById('zen-view'),

  heroGreeting: document.getElementById('hero-greeting'),
  heroTitle: document.getElementById('hero-title'),
  heroSlogan: document.getElementById('hero-slogan'),
  vibeChips: document.getElementById('vibe-chips'),
  homeReplaySection: document.getElementById('home-replay-section'),
  homeReplayGrid: document.getElementById('home-replay-grid'),
  playReplayBtn: document.getElementById('play-replay-btn'),
  homeHitsSection: document.getElementById('home-hits-section'),
  homeHitsGrid: document.getElementById('home-hits-grid'),
  playHitsBtn: document.getElementById('play-hits-btn'),
  homeSmartSection: document.getElementById('home-smart-section'),
  homeSmartGrid: document.getElementById('home-smart-grid'),
  playSmartBtn: document.getElementById('play-smart-btn'),
  homeTopicsSection: document.getElementById('home-topics-section'),
  homeTopicPills: document.getElementById('home-topic-pills'),
  homeTopicGrid: document.getElementById('home-topic-grid'),
  playTopicBtn: document.getElementById('play-topic-btn'),
  homeArtistsSection: document.getElementById('home-artists-section'),
  homeArtistsGrid: document.getElementById('home-artists-grid'),
  homeDynamicSections: document.getElementById('home-dynamic-sections'),
  homeDynamicSentinelWrap: document.getElementById('home-dynamic-sentinel-wrap'),
  homeDynamicSentinel: document.getElementById('home-dynamic-sentinel'),
  homeDynamicLoader: document.getElementById('home-dynamic-loader'),
  homeFavoritesSection: document.getElementById('home-favorites-section'),
  homeFavoritesGrid: document.getElementById('home-favorites-grid'),
  playFavoritesBtn: document.getElementById('play-favorites-btn'),

  artistBanner: document.getElementById('artist-banner'),
  artistBannerAvatar: document.getElementById('artist-banner-avatar'),
  artistBannerTag: document.getElementById('artist-banner-tag'),
  artistBannerName: document.getElementById('artist-banner-name'),
  artistBannerMeta: document.getElementById('artist-banner-meta'),
  artistPlayAllBtn: document.getElementById('artist-play-all-btn'),
  artistShuffleBtn: document.getElementById('artist-shuffle-btn'),
  artistFollowBtn: document.getElementById('artist-follow-btn'),
  albumSaveBtn: document.getElementById('album-save-btn'),
  artistAlbumsWrap: document.getElementById('artist-albums-wrap'),
  artistAlbumsGrid: document.getElementById('artist-albums-grid'),

  resultsHeading: document.getElementById('results-heading'),
  resultsSubtitle: document.getElementById('results-subtitle'),
  resultsList: document.getElementById('results-list'),
  resultsMoreWrap: document.getElementById('results-more-wrap'),
  resultsSentinel: document.getElementById('results-sentinel'),
  loadMoreResultsBtn: document.getElementById('load-more-results-btn'),
  clearHistoryResultsBtn: document.getElementById('clear-history-results-btn'),
  downloadAllResultsBtn: document.getElementById('download-all-results-btn'),
  playAllResultsBtn: document.getElementById('play-all-results-btn'),

  zenBackdropImg: document.getElementById('zen-backdrop-img'),
  zenArt: document.getElementById('zen-art'),
  zenVisualizer: document.getElementById('zen-visualizer'),
  zenTitle: document.getElementById('zen-title'),
  zenArtist: document.getElementById('zen-artist'),
  zenLikeBtn: document.getElementById('zen-like-btn'),
  zenSavePlBtn: document.getElementById('zen-save-pl-btn'),
  zenDownloadBtn: document.getElementById('zen-download-btn'),
  zenExitBtn: document.getElementById('zen-exit-btn'),

  dockTabs: document.getElementById('dock-tabs'),
  zenTabQueue: document.getElementById('zen-tab-queue'),
  zenTabLyrics: document.getElementById('zen-tab-lyrics'),
  zenQueuePane: document.getElementById('zen-queue-pane'),
  zenLyricsPane: document.getElementById('zen-lyrics-pane'),

  queueSummary: document.getElementById('queue-summary'),
  autoplayToggle: document.getElementById('autoplay-toggle'),
  saveQueuePlaylistBtn: document.getElementById('save-queue-playlist-btn'),
  clearUpcomingBtn: document.getElementById('clear-upcoming-btn'),
  queueList: document.getElementById('queue-list'),
  loadMoreQueueBtn: document.getElementById('load-more-queue-btn'),

  lyricsSource: document.getElementById('lyrics-source'),
  lyricsBody: document.getElementById('lyrics-body'),

  librarySidebar: document.getElementById('library-sidebar'),
  libRecentBtn: document.getElementById('lib-recent-btn'),
  libLikesBtn: document.getElementById('lib-likes-btn'),
  libRecentCount: document.getElementById('lib-recent-count'),
  libLikesCount: document.getElementById('lib-likes-count'),
  libArtistsToggleBtn: document.getElementById('lib-artists-toggle-btn'),
  libArtistsCount: document.getElementById('lib-artists-count'),
  libArtistsList: document.getElementById('lib-artists-list'),
  libAlbumsCount: document.getElementById('lib-albums-count'),
  libAlbumsList: document.getElementById('lib-albums-list'),
  libCreatePlaylistBtn: document.getElementById('lib-create-playlist-btn'),
  libPlaylistsList: document.getElementById('lib-playlists-list'),

  playerBar: document.getElementById('player-bar'),
  playerArtBtn: document.getElementById('player-art-btn'),
  playerArt: document.getElementById('player-art'),
  playerTitle: document.getElementById('player-title'),
  playerArtist: document.getElementById('player-artist'),
  playerLikeBtn: document.getElementById('player-like-btn'),
  shuffleBtn: document.getElementById('shuffle-btn'),
  prevBtn: document.getElementById('prev-btn'),
  playPauseBtn: document.getElementById('play-pause-btn'),
  playIconPlay: document.getElementById('play-icon-play'),
  playIconPause: document.getElementById('play-icon-pause'),
  playSpinner: document.getElementById('play-spinner'),
  restartBtn: document.getElementById('restart-btn'),
  nextBtn: document.getElementById('next-btn'),
  repeatBtn: document.getElementById('repeat-btn'),
  repeatOneBadge: document.getElementById('repeat-one-badge'),
  timeCurrent: document.getElementById('time-current'),
  timeTotal: document.getElementById('time-total'),
  seekBar: document.getElementById('seek-bar'),
  seekBuffer: document.getElementById('seek-buffer'),
  seekFill: document.getElementById('seek-fill'),
  seekThumb: document.getElementById('seek-thumb'),
  seekTooltip: document.getElementById('seek-tooltip'),
  pipelineBtn: document.getElementById('pipeline-btn'),
  playerDownloadBtn: document.getElementById('player-download-btn'),
  muteBtn: document.getElementById('mute-btn'),
  volIconOn: document.getElementById('vol-icon-on'),
  volIconOff: document.getElementById('vol-icon-off'),
  volumeSlider: document.getElementById('volume-slider'),
  zenToggleBtn: document.getElementById('zen-toggle-btn'),

  pipelinePopover: document.getElementById('pipeline-popover'),
  closePipelinePopover: document.getElementById('close-pipeline-popover'),
  eqQuickPills: document.querySelectorAll('#eq-quick-pills .chip-btn'),

  personalizeModal: document.getElementById('personalize-modal'),
  closePersonalizeBtn: document.getElementById('close-personalize-btn'),
  langBtns: document.querySelectorAll('.lang-btn'),
  prefName: document.getElementById('pref-name'),
  prefSlogan: document.getElementById('pref-slogan'),
  ytModalAvatar: document.getElementById('yt-modal-avatar'),
  ytModalAvatarFallback: document.getElementById('yt-modal-avatar-fallback'),
  ytAccountName: document.getElementById('yt-account-name'),
  ytAccountSub: document.getElementById('yt-account-sub'),
  ytSigninBtn: document.getElementById('yt-signin-btn'),
  ytCompleteLoginBtn: document.getElementById('yt-complete-login-btn'),
  ytSyncNowBtn: document.getElementById('yt-sync-now-btn'),
  ytSignoutBtn: document.getElementById('yt-signout-btn'),
  ytCookieInput: document.getElementById('yt-cookie-input'),
  ytImportCookieBtn: document.getElementById('yt-import-cookie-btn'),
  themeSwatches: document.querySelectorAll('.theme-swatch'),
  prefAccent: document.getElementById('pref-accent'),
  resetAccentBtn: document.getElementById('reset-accent-btn'),
  fontBtns: document.querySelectorAll('.font-choice-btn'),
  prefAura: document.getElementById('pref-aura'),
  prefVisualizer: document.getElementById('pref-visualizer'),
  prefStreamFormat: document.getElementById('pref-stream-format'),
  prefMp3Bitrate: document.getElementById('pref-mp3-bitrate'),
  prefNormalize: document.getElementById('pref-normalize'),
  engineStatusText: document.getElementById('engine-status-text'),
  engineSubText: document.getElementById('engine-sub-text'),
  checkYtdlpBtn: document.getElementById('check-ytdlp-btn'),
  openDownloadsBtn: document.getElementById('open-downloads-btn'),
  cacheUsageText: document.getElementById('cache-usage-text'),
  clearCacheBtn: document.getElementById('clear-cache-btn'),
  exportDataBtn: document.getElementById('export-data-btn'),
  importDataInput: document.getElementById('import-data-input'),

  playlistModal: document.getElementById('playlist-modal'),
  closePlaylistModal: document.getElementById('close-playlist-modal'),
  newPlaylistName: document.getElementById('new-playlist-name'),
  createPlaylistBtn: document.getElementById('create-playlist-btn'),
  playlistPickerList: document.getElementById('playlist-picker-list'),

  uiTooltip: document.getElementById('ui-tooltip'),
  toastContainer: document.getElementById('toast-container'),
};

const visualizer = new VisualizerController(els.zenVisualizer, engine);

let activeView = 'home';
let activeResultsMode = 'search'; // 'search' | 'explore' | 'artist' | 'album' | 'playlist' | 'history' | 'favorites'
let activeZenTab = 'queue'; // 'queue' | 'lyrics'
let dockOpen = false;
let searchFilter = 'all';
let currentResults = [];
let smartRecommendations = [];
let todaysHits = [];
let homeSections = [];
let topicShelves = [];
let activeTopicId = '';
const topicTracksCache = new Map(); // topicId -> { tracks, nextCursor, hasMore, loading }
let topicAbortCtrl = null;
let recsAbortCtrl = null;
let artistsForYou = [];
let currentArtistInfo = null;
let currentAlbumInfo = null;
const recentShownIds = [];
const replayPager = { allTracks: [], visibleCount: 10 };
const hitsPager = { cursor: null, hasMore: false, loading: false, seenIds: new Set() };
const smartPager = { cursor: null, hasMore: false, loading: false, seenIds: new Set() };
const homeSectionsPager = { cursor: null, hasMore: false, loading: false, seenTitles: new Set() };
const topicsCatalogPager = { offset: 0, hasMore: true, loading: false };
const favoritesHomePager = { visibleCount: 10 };
const libraryVisibleLimit = { artists: 15, albums: 18, playlists: 18 };
let libArtistsExpanded = false;
const artistsPager = { cursor: null, hasMore: false, loading: false, seenNames: new Set() };
let isRefreshingAll = false;
let ytSyncRunning = false;
let pendingPlaylistTrack = null;
let searchAbortCtrl = null;
let suggestionAbortCtrl = null;
let suggestionIndex = -1;
let currentSuggestions = [];
let consecutiveErrors = 0;
let playbackSeq = 0;
let activeExtendPromise = null;
let activeExtendSeq = 0;
let isLoadingMoreQueue = false;
let isSeekingDrag = false;
let batchDownloadCancel = false;
let batchDownloadRunning = false;
let lastSavedPosition = -1;
let bgLayerToggle = false;
let currentBgSource = '';
let lastBgProbeUrl = '';
let lastBgProbeImg = null;
let pendingZenBackdropUrl = '';
let appliedZenBackdropUrl = '';
let loadedStreamFormat = store.prefs.streamFormat || 'aac';
let lastQueueSignature = '';
let prefetchedPlaybackSeq = 0;
let prefetchSettleTimer = null;
let upnextAbortCtrl = null;
let lyricsAbortCtrl = null;
let lastTimeCurrentText = '';
let lastTimeTotalText = '';
let lastSeekRatioStr = '';
let lastBufferRatioStr = '';
let lastPointerResolveAt = 0;
const PRE_RESOLVE_TTL_MS = 15_000;
const preResolvedKeys = new Map();
let shufflePlayedIds = new Set();
const loadedOptionalFonts = new Set();
const navHistory = [];

const resultsPager = {
  mode: 'search',
  query: '',
  type: 'all',
  artistId: '',
  artistName: '',
  albumId: '',
  albumTitle: '',
  playlistName: '',
  playlistId: '',
  remotePlaylistId: '',
  localTracks: [],
  localOffset: 0,
  cursor: null,
  hasMore: false,
  loading: false,
  seenIds: new Set(),
};

function escapeHtml(text) {
  return String(text || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function formatTime(sec) {
  const s = Math.max(0, Math.floor(Number(sec) || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(r).padStart(2, '0')}`;
  return `${m}:${String(r).padStart(2, '0')}`;
}

function formatBytes(bytes) {
  const b = Number(bytes) || 0;
  if (b < 1024 * 1024) return `${Math.round(b / 1024)} KB`;
  return `${(b / (1024 * 1024)).toFixed(1)} MB`;
}

function showToast(message) {
  const el = document.createElement('div');
  el.className = 'toast';
  el.textContent = message;
  els.toastContainer.appendChild(el);
  setTimeout(() => {
    el.style.opacity = '0';
    setTimeout(() => el.remove(), 200);
  }, 2400);
}

function getGreetingByHour() {
  const hr = new Date().getHours();
  if (hr < 12) return t('greetingMorning');
  if (hr < 18) return t('greetingAfternoon');
  return t('greetingEvening');
}

function contrastForHex(hex) {
  const cleaned = hex.replace('#', '');
  if (cleaned.length !== 6) return '#111111';
  const r = parseInt(cleaned.slice(0, 2), 16);
  const g = parseInt(cleaned.slice(2, 4), 16);
  const b = parseInt(cleaned.slice(4, 6), 16);
  const luminance = (0.299 * r + 0.587 * g + 0.114 * b) / 255;
  return luminance > 0.62 ? '#121216' : '#ffffff';
}

function resolveArtUrl(rawUrl) {
  if (!rawUrl) return FALLBACK_ART_URL;
  return rawUrl;
}

function bindImageFallback(imgEl) {
  imgEl.addEventListener('error', () => {
    if (!imgEl.src.endsWith(FALLBACK_ART_URL)) {
      imgEl.src = FALLBACK_ART_URL;
    }
  });
}

function syncZenBackdrop() {
  if (!dockOpen) return;
  const target = pendingZenBackdropUrl || FALLBACK_ART_URL;
  if (target === appliedZenBackdropUrl) return;
  appliedZenBackdropUrl = target;
  els.zenBackdropImg.style.backgroundImage = `url("${target.replace(/"/g, '%22')}")`;
}

function updateDynamicBackground(rawArtUrl) {
  const targetUrl = rawArtUrl ? api.buildArtworkProxyUrl(rawArtUrl) : '';
  pendingZenBackdropUrl = targetUrl || FALLBACK_ART_URL;
  syncZenBackdrop();

  const clearLayers = () => {
    els.dynamicBgA.classList.remove('active', 'has-art');
    els.dynamicBgB.classList.remove('active', 'has-art');
    els.dynamicBgA.style.backgroundImage = 'none';
    els.dynamicBgB.style.backgroundImage = 'none';
  };

  if (!store.prefs.auraEnabled || !targetUrl) {
    currentBgSource = '';
    clearLayers();
    applyDynamicCoverAura('', false);
    return;
  }

  const setLayerImage = (url) => {
    const nextLayer = bgLayerToggle ? els.dynamicBgA : els.dynamicBgB;
    const prevLayer = bgLayerToggle ? els.dynamicBgB : els.dynamicBgA;
    bgLayerToggle = !bgLayerToggle;

    nextLayer.style.backgroundImage = `url("${url.replace(/"/g, '%22')}")`;
    nextLayer.classList.add('has-art', 'active');
    prevLayer.classList.remove('active');
  };

  if (targetUrl === currentBgSource && lastBgProbeUrl === targetUrl && lastBgProbeImg) {
    setLayerImage(targetUrl);
    applyDynamicCoverAura(rawArtUrl, true, lastBgProbeImg);
    return;
  }

  currentBgSource = targetUrl;

  const probe = new Image();
  probe.crossOrigin = 'anonymous';
  probe.onload = () => {
    lastBgProbeUrl = targetUrl;
    lastBgProbeImg = probe;
    if (currentBgSource === targetUrl && store.prefs.auraEnabled) {
      setLayerImage(targetUrl);
      applyDynamicCoverAura(rawArtUrl, true, probe);
    }
  };
  probe.onerror = () => {
    if (currentBgSource === targetUrl) {
      clearLayers();
      applyDynamicCoverAura('', false);
    }
  };
  probe.src = targetUrl;
}

function buildArtistLinksHtml(track) {
  const list =
    Array.isArray(track?.artistDetails) && track.artistDetails.length > 0
      ? track.artistDetails
      : [{ name: track?.artist || 'Unknown Artist', id: track?.artistId || '' }];

  return list
    .map((a) => {
      const name = String(a?.name || '').trim();
      if (!name) return '';
      const id = String(a?.id || '').trim();
      const titleAttr = escapeHtml(t('artistOpenTitle', { artist: name }));
      return `<span class="artist-link" role="button" tabindex="0" data-artist-name="${escapeHtml(name)}" data-artist-id="${escapeHtml(id)}" title="${titleAttr}">${escapeHtml(name)}</span>`;
    })
    .filter(Boolean)
    .join(', ');
}

function attachArtistLinkHandlers(container) {
  container.querySelectorAll('.artist-link').forEach((el) => {
    const open = (e) => {
      e.stopPropagation();
      const name = el.dataset.artistName || '';
      const id = el.dataset.artistId || '';
      if (name || id) {
        openArtistView({ id, name });
      }
    };
    el.addEventListener('click', open);
    el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        open(e);
      }
    });
  });
}

function updateBreadcrumb() {
  if (activeView === 'home') {
    els.breadcrumbLabel.textContent = t('breadcrumbHome');
  } else if (activeResultsMode === 'explore') {
    els.breadcrumbLabel.textContent = t('breadcrumbExplore');
  } else if (activeResultsMode === 'artist') {
    els.breadcrumbLabel.textContent = resultsPager.artistName || t('breadcrumbArtist');
  } else if (activeResultsMode === 'album') {
    els.breadcrumbLabel.textContent = resultsPager.albumTitle || t('breadcrumbAlbum');
  } else if (activeResultsMode === 'playlist') {
    els.breadcrumbLabel.textContent = resultsPager.playlistName || t('breadcrumbPlaylist');
  } else if (activeResultsMode === 'history') {
    els.breadcrumbLabel.textContent = t('breadcrumbHistory');
  } else if (activeResultsMode === 'favorites') {
    els.breadcrumbLabel.textContent = t('breadcrumbFavorites');
  } else {
    els.breadcrumbLabel.textContent = resultsPager.query || t('breadcrumbSearch');
  }
  const showBack = activeView === 'results' && navHistory.length > 0 && ['artist', 'album', 'playlist'].includes(activeResultsMode);
  els.navBackBtn.classList.toggle('hidden', !showBack);
}

function pushCurrentNavSnapshot() {
  if (activeView === 'home') {
    navHistory.push({ view: 'home' });
  } else if (activeView === 'results') {
    navHistory.push({
      view: 'results',
      mode: activeResultsMode,
      query: resultsPager.query,
      type: resultsPager.type,
      artistId: resultsPager.artistId,
      artistName: resultsPager.artistName,
      albumId: resultsPager.albumId,
      albumTitle: resultsPager.albumTitle,
      playlistName: resultsPager.playlistName,
      playlistId: resultsPager.playlistId || '',
    });
  }
  if (navHistory.length > 15) navHistory.shift();
}

function goBack() {
  const prev = navHistory.pop();
  if (!prev) {
    setView('home');
    return;
  }
  if (prev.view === 'home') {
    setView('home');
    return;
  }
  if (prev.mode === 'explore') {
    openExplore({ pushHistory: false });
  } else if (prev.mode === 'artist') {
    openArtistView({ id: prev.artistId, name: prev.artistName }, { pushHistory: false });
  } else if (prev.mode === 'album') {
    openAlbumView({ id: prev.albumId, title: prev.albumTitle }, { pushHistory: false });
  } else if (prev.mode === 'history') {
    openHistoryView({ pushHistory: false });
  } else if (prev.mode === 'favorites') {
    openLikesView({ pushHistory: false });
  } else if (prev.mode === 'playlist' && prev.playlistId) {
    const found = store.playlists.find((p) => p.id === prev.playlistId);
    if (found) openPlaylistView(found, { pushHistory: false });
    else setView('home');
  } else if (prev.mode === 'search' && prev.query) {
    els.searchInput.value = prev.query;
    els.searchClearBtn.classList.toggle('hidden', !prev.query);
    performSearch(prev.query, { pushHistory: false });
  } else {
    setView('home');
  }
}

function applyTranslations() {
  const lang = store.prefs.language === 'vi' ? 'vi' : 'en';
  document.documentElement.lang = lang;

  document.querySelectorAll('[data-i18n]').forEach((el) => {
    const key = el.dataset.i18n;
    if (key) el.textContent = t(key);
  });

  els.navBackBtn.title = t('backTooltip');
  els.brandBtn.title = t('brandHomeTitle');
  els.ytAccountBtn.title = t('ytAccountTitle');
  els.searchInput.placeholder = t('searchPlaceholder');
  els.searchClearBtn.title = t('searchClearTitle');
  els.navPersonalizeBtn.title = t('navSettingsTitle');
  els.playerArtBtn.title = t('expandPlayerTooltip');
  els.zenToggleBtn.title = t('expandPlayerTooltip');
  els.zenExitBtn.title = t('collapseBtn');
  els.prevBtn.title = t('prevTooltip');
  els.playPauseBtn.title = t('playPauseTooltip');
  els.restartBtn.title = t('restartTooltip');
  els.nextBtn.title = t('nextTooltip');
  els.shuffleBtn.title = t('shuffleTooltip');
  els.pipelineBtn.title = t('eqPresetLabel');
  els.pipelineBtn.setAttribute('aria-label', t('eqPresetLabel'));
  els.muteBtn.title = t('muteTooltip');
  els.playerLikeBtn.title = t('likeBtn');
  els.zenLikeBtn.title = t('likeBtn');
  els.zenSavePlBtn.title = t('savePlaylistBtn');
  els.zenDownloadBtn.title = `${t('downloadMp3Btn')} (D)`;
  els.playerDownloadBtn.title = `${t('downloadMp3Btn')} (D)`;
  els.newPlaylistName.placeholder = t('playlistNamePlaceholder');
  els.prefName.placeholder = t('fieldDisplayNamePlaceholder');
  els.prefSlogan.placeholder = t('fieldSloganPlaceholder');

  const current = getCurrentTrack();
  if (!current) {
    document.title = t('pageTitleIdle');
    els.zenTitle.textContent = t('nowPlayingEmptyTitle');
    els.zenArtist.textContent = t('nowPlayingEmptyArtist');
  } else {
    document.title = `${current.title} — ${current.artist} | MyMuse`;
    els.playerTitle.textContent = current.title;
    els.zenTitle.textContent = current.title;
  }

  syncHeroIdentityText();
  updateBreadcrumb();
  updateRepeatShuffleUI();
  syncLikeButtons();
  syncArtistFollowButton();
  syncAlbumSaveButton();
  syncYouTubeAccountUI();
  syncCustomSelects();
  renderQueue({ force: true });
  renderLibrary({ force: true });
  renderHomeShelves({ force: true });
  if (!els.personalizeModal.classList.contains('hidden')) {
    refreshCacheStatsUI();
    refreshEngineStatsUI();
  }
}

function ensureOptionalFontLoaded(fontKey) {
  const map = {
    vietnam: 'https://fonts.googleapis.com/css2?family=Be+Vietnam+Pro:wght@400;500;600;700&display=swap',
    grotesk: 'https://fonts.googleapis.com/css2?family=Space+Grotesk:wght@400;500;600;700&display=swap',
    serif: 'https://fonts.googleapis.com/css2?family=Lora:ital,wght@0,500;0,600;1,400&display=swap',
    mono: 'https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@400;500;600&display=swap',
  };
  const href = map[fontKey];
  if (!href || loadedOptionalFonts.has(fontKey) || typeof document === 'undefined') return;
  loadedOptionalFonts.add(fontKey);
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = href;
  document.head.appendChild(link);
}

function syncHeroIdentityText() {
  const { prefs } = store;
  const rawName = (prefs.displayName || '').trim();
  const isDefaultName = !rawName || rawName === 'Bạn' || rawName === 'You';
  const name = isDefaultName ? t('defaultName') : rawName;

  const rawSlogan = (prefs.slogan || '').trim();
  const isDefaultSlogan =
    !rawSlogan ||
    rawSlogan === 'Your personal space for effortless listening.' ||
    rawSlogan === 'Không gian nghe nhạc tối giản dành riêng cho bạn.' ||
    /youtube/i.test(rawSlogan);

  els.heroGreeting.textContent = `${getGreetingByHour()}, ${name}`;
  els.heroTitle.textContent = t('heroTitle', { name });
  els.heroSlogan.textContent = isDefaultSlogan ? t('defaultSlogan') : rawSlogan;
}

function syncAccentPrefs() {
  const { prefs } = store;
  const root = document.documentElement;
  if (prefs.customAccent) {
    root.style.setProperty('--accent', prefs.customAccent);
    root.style.setProperty('--accent-secondary', prefs.customAccent);
    root.style.setProperty('--accent-contrast', contrastForHex(prefs.customAccent));
    els.prefAccent.value = prefs.customAccent;
  } else {
    root.style.removeProperty('--accent');
    root.style.removeProperty('--accent-secondary');
    root.style.removeProperty('--accent-contrast');
  }
  visualizer.refreshAccent();
}

function syncThemeAndFontPrefs() {
  const { prefs } = store;
  const root = document.documentElement;
  root.setAttribute('data-theme', prefs.theme || 'paper');
  root.setAttribute('data-font', prefs.font || 'sans');
  ensureOptionalFontLoaded(prefs.font);
  syncAccentPrefs();

  els.themeSwatches.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.themeChoice === prefs.theme);
  });
  els.fontBtns.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.fontChoice === prefs.font);
  });
}

function syncEqPrefs() {
  const { prefs } = store;
  engine.setEqPreset(prefs.eqPreset);
  els.eqQuickPills.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.eq === prefs.eqPreset);
  });
  els.pipelineBtn.classList.toggle('active', Boolean(prefs.eqPreset && prefs.eqPreset !== 'flat'));
}

function syncAuraPrefs() {
  const enabled = Boolean(store.prefs.auraEnabled);
  els.ambientAura.classList.toggle('off', !enabled);
  els.dynamicBg.classList.toggle('off', !enabled);
  els.prefAura.checked = enabled;
}

function applyPreferences({ withTranslations = true } = {}) {
  const { prefs } = store;
  syncThemeAndFontPrefs();
  syncAuraPrefs();
  visualizer.setEnabled(prefs.visualizerEnabled);
  syncEqPrefs();
  engine.setNormalize(prefs.normalizeAudio);
  engine.setVolume(prefs.volume);
  engine.setMuted(prefs.muted);

  syncHeroIdentityText();

  els.autoplayToggle.checked = Boolean(prefs.autoplay);
  els.volumeSlider.value = String(prefs.volume ?? 0.85);
  updateVolumeIcons();

  if (document.activeElement !== els.prefName) {
    els.prefName.value = prefs.displayName || '';
  }
  if (document.activeElement !== els.prefSlogan) {
    els.prefSlogan.value = prefs.slogan || '';
  }
  els.prefVisualizer.checked = Boolean(prefs.visualizerEnabled);
  els.prefStreamFormat.value = prefs.streamFormat || 'aac';
  els.prefMp3Bitrate.value = String(prefs.mp3Bitrate || 320);
  els.prefNormalize.checked = Boolean(prefs.normalizeAudio);

  els.langBtns.forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.langChoice === (prefs.language || 'en'));
  });

  if (withTranslations) {
    applyTranslations();
    renderVibeChips();
  }
  syncCustomSelects();
}

const customSelectRegistry = new Map();
let customSelectDocBound = false;

function syncCustomSelect(select) {
  const ctrl = customSelectRegistry.get(select);
  if (!ctrl) return;

  const opts = [...select.options];
  const existingBtns = [...ctrl.menu.children];

  if (existingBtns.length !== opts.length) {
    ctrl.menu.innerHTML = '';
    opts.forEach((opt, idx) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'ui-select-option';
      btn.setAttribute('role', 'option');
      btn.dataset.value = opt.value;
      btn.dataset.index = String(idx);

      const textSpan = document.createElement('span');
      textSpan.className = 'ui-select-option-text';
      textSpan.textContent = opt.textContent;

      const checkSpan = document.createElement('span');
      checkSpan.className = 'ui-select-check';
      checkSpan.setAttribute('aria-hidden', 'true');
      checkSpan.innerHTML =
        '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 8.5 6.5 11.8 12.8 4.6"/></svg>';

      btn.append(textSpan, checkSpan);
      ctrl.menu.appendChild(btn);
    });
  } else {
    opts.forEach((opt, idx) => {
      const btn = existingBtns[idx];
      btn.dataset.value = opt.value;
      const textSpan = btn.querySelector('.ui-select-option-text');
      if (textSpan) textSpan.textContent = opt.textContent;
    });
  }

  const selectedIdx = Math.max(0, select.selectedIndex);
  const selectedOpt = opts[selectedIdx] || opts[0];
  ctrl.label.textContent = selectedOpt ? selectedOpt.textContent : '';

  [...ctrl.menu.children].forEach((btn, idx) => {
    const isSelected = idx === selectedIdx;
    btn.classList.toggle('is-selected', isSelected);
    btn.setAttribute('aria-selected', isSelected ? 'true' : 'false');
  });
}

function syncCustomSelects() {
  for (const select of customSelectRegistry.keys()) {
    syncCustomSelect(select);
  }
}

function setCustomSelectFocus(ctrl, idx) {
  const items = [...ctrl.menu.children];
  if (!items.length) return;
  const clamped = ((idx % items.length) + items.length) % items.length;
  ctrl.focusIndex = clamped;
  items.forEach((btn, i) => btn.classList.toggle('is-focused', i === clamped));
  items[clamped]?.scrollIntoView({ block: 'nearest' });
}

function closeAllCustomSelects({ except = null, returnFocus = false } = {}) {
  let closedAny = false;
  for (const ctrl of customSelectRegistry.values()) {
    if (ctrl === except) continue;
    if (ctrl.wrapper.classList.contains('is-open')) {
      ctrl.wrapper.classList.remove('is-open', 'is-open-up');
      ctrl.trigger.setAttribute('aria-expanded', 'false');
      [...ctrl.menu.children].forEach((btn) => btn.classList.remove('is-focused'));
      closedAny = true;
      if (returnFocus) ctrl.trigger.focus();
    }
  }
  return closedAny;
}

function openCustomSelect(ctrl) {
  closeAllCustomSelects({ except: ctrl });
  syncCustomSelect(ctrl.select);

  const modalBody = ctrl.wrapper.closest('.modal-body');
  const triggerRect = ctrl.trigger.getBoundingClientRect();
  const containerRect = modalBody
    ? modalBody.getBoundingClientRect()
    : { top: 8, bottom: window.innerHeight - 8 };
  const needed = Math.min(220, ctrl.select.options.length * 36 + 14);
  const spaceBelow = containerRect.bottom - triggerRect.bottom;
  const spaceAbove = triggerRect.top - containerRect.top;
  ctrl.wrapper.classList.toggle('is-open-up', spaceBelow < needed && spaceAbove > spaceBelow);

  ctrl.wrapper.classList.add('is-open');
  ctrl.trigger.setAttribute('aria-expanded', 'true');
  setCustomSelectFocus(ctrl, Math.max(0, ctrl.select.selectedIndex));
}

function commitCustomSelectIndex(ctrl, idx) {
  const opt = ctrl.select.options[idx];
  if (!opt) return;
  const changed = ctrl.select.value !== opt.value;
  ctrl.select.value = opt.value;
  closeAllCustomSelects({ returnFocus: true });
  syncCustomSelect(ctrl.select);
  if (changed) {
    ctrl.select.dispatchEvent(new Event('change', { bubbles: true }));
  }
}

function initCustomSelects() {
  if (typeof document === 'undefined') return;
  document.querySelectorAll('#personalize-modal .field select').forEach((select) => {
    if (customSelectRegistry.has(select)) return;

    const wrapper = document.createElement('div');
    wrapper.className = 'ui-select';

    const trigger = document.createElement('button');
    trigger.type = 'button';
    trigger.className = 'ui-select-trigger';
    trigger.setAttribute('aria-haspopup', 'listbox');
    trigger.setAttribute('aria-expanded', 'false');

    const label = document.createElement('span');
    label.className = 'ui-select-label';

    const chevron = document.createElement('span');
    chevron.className = 'ui-select-chevron';
    chevron.setAttribute('aria-hidden', 'true');
    chevron.innerHTML =
      '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m4 6 4 4 4-4"/></svg>';

    trigger.append(label, chevron);

    const menu = document.createElement('div');
    menu.className = 'ui-select-menu';
    menu.setAttribute('role', 'listbox');

    wrapper.append(trigger, menu);
    select.parentNode.insertBefore(wrapper, select);
    select.classList.add('ui-native-select');
    select.tabIndex = -1;
    select.setAttribute('aria-hidden', 'true');

    const ctrl = { select, wrapper, trigger, label, menu, focusIndex: 0 };
    customSelectRegistry.set(select, ctrl);
    syncCustomSelect(select);

    trigger.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (wrapper.classList.contains('is-open')) {
        closeAllCustomSelects();
      } else {
        openCustomSelect(ctrl);
      }
    });

    trigger.addEventListener('keydown', (e) => {
      const isOpen = wrapper.classList.contains('is-open');
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        e.stopPropagation();
        if (!isOpen) {
          openCustomSelect(ctrl);
        } else {
          const step = e.key === 'ArrowDown' ? 1 : -1;
          setCustomSelectFocus(ctrl, ctrl.focusIndex + step);
        }
      } else if (e.key === 'Home' && isOpen) {
        e.preventDefault();
        setCustomSelectFocus(ctrl, 0);
      } else if (e.key === 'End' && isOpen) {
        e.preventDefault();
        setCustomSelectFocus(ctrl, ctrl.select.options.length - 1);
      } else if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        e.stopPropagation();
        if (!isOpen) {
          openCustomSelect(ctrl);
        } else {
          commitCustomSelectIndex(ctrl, ctrl.focusIndex);
        }
      } else if (e.key === 'Escape' && isOpen) {
        e.preventDefault();
        e.stopPropagation();
        closeAllCustomSelects({ returnFocus: true });
      } else if (e.key === 'Tab' && isOpen) {
        closeAllCustomSelects();
      }
    });

    menu.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      const optBtn = e.target.closest('.ui-select-option');
      if (!optBtn) return;
      commitCustomSelectIndex(ctrl, Number(optBtn.dataset.index));
    });

    select.addEventListener('change', () => syncCustomSelect(select));
  });

  if (!customSelectDocBound) {
    customSelectDocBound = true;
    document.addEventListener('click', (e) => {
      if (!e.target.closest('.ui-select')) {
        closeAllCustomSelects();
      }
    });
  }
}

function syncSearchFilterVisibility() {
  const show = activeView === 'results' && activeResultsMode === 'search';
  els.searchFilterGroup.classList.toggle('hidden', !show);
}

function updateNavActiveButtons() {
  els.navHomeBtn.classList.toggle('active', activeView === 'home');
  els.navExploreBtn.classList.toggle('active', activeView === 'results' && activeResultsMode === 'explore');
  updateBreadcrumb();
  syncSearchFilterVisibility();
}

function syncLibraryActiveNav() {
  els.libRecentBtn.classList.toggle('active', activeView === 'results' && activeResultsMode === 'history');
  els.libLikesBtn.classList.toggle('active', activeView === 'results' && activeResultsMode === 'favorites');
  syncSidebarArtistActiveState(
    activeView === 'results' && activeResultsMode === 'artist' ? resultsPager.artistId : '',
    activeView === 'results' && activeResultsMode === 'artist' ? resultsPager.artistName : ''
  );
}

function syncDockVisibility() {
  els.zenView.classList.toggle('collapsed', !dockOpen);
  els.appShell.classList.toggle('zen-open', dockOpen);
  document.body.classList.toggle('zen-open', dockOpen);
  els.zenToggleBtn.classList.toggle('active', dockOpen);
  if (dockOpen) {
    syncZenBackdrop();
  }
  visualizer.setVisible(dockOpen && activeZenTab === 'queue');
}

function setView(viewName) {
  activeView = viewName;
  els.homeView.classList.toggle('active', viewName === 'home');
  els.resultsView.classList.toggle('active', viewName === 'results');
  updateNavActiveButtons();

  if (viewName === 'home') {
    renderHomeShelves();
  }
  syncLibraryActiveNav();
}

function setZenSideTab(tabName) {
  activeZenTab = tabName === 'lyrics' ? 'lyrics' : 'queue';
  els.dockTabs.dataset.activeTab = activeZenTab;
  els.zenTabQueue.classList.toggle('active', activeZenTab === 'queue');
  els.zenTabLyrics.classList.toggle('active', activeZenTab === 'lyrics');
  els.zenQueuePane.classList.toggle('is-active', activeZenTab === 'queue');
  els.zenLyricsPane.classList.toggle('is-active', activeZenTab === 'lyrics');
  els.zenQueuePane.setAttribute('aria-hidden', String(activeZenTab !== 'queue'));
  els.zenLyricsPane.setAttribute('aria-hidden', String(activeZenTab !== 'lyrics'));
  els.zenView.classList.toggle('lyrics-mode', activeZenTab === 'lyrics');
  visualizer.setVisible(dockOpen && activeZenTab === 'queue');

  if (activeZenTab === 'lyrics') {
    const track = getCurrentTrack();
    if (track) loadLyricsForTrack(track.id);
  }
}

function renderVibeChips(adding = false) {
  if (!Array.isArray(store.prefs.vibes)) {
    store.prefs.vibes = [...DEFAULT_PREFS.vibes];
  }
  const vibes = store.prefs.vibes;
  els.vibeChips.innerHTML = '';

  vibes.forEach((vibe, idx) => {
    const chip = document.createElement('div');
    chip.className = 'vibe-chip';

    const labelBtn = document.createElement('button');
    labelBtn.type = 'button';
    labelBtn.className = 'vibe-chip-label';
    labelBtn.textContent = vibe;
    labelBtn.addEventListener('click', () => {
      els.searchInput.value = vibe;
      els.searchClearBtn.classList.remove('hidden');
      performSearch(vibe);
    });

    const removeBtn = document.createElement('button');
    removeBtn.type = 'button';
    removeBtn.className = 'vibe-chip-remove';
    removeBtn.textContent = '×';
    removeBtn.title = t('removeMoodTitle');
    removeBtn.setAttribute('aria-label', `${t('removeMoodTitle')}: ${vibe}`);
    removeBtn.addEventListener('click', (e) => {
      e.stopPropagation();
      store.prefs.vibes.splice(idx, 1);
      persistState(true);
      renderVibeChips(false);
    });

    chip.append(labelBtn, removeBtn);
    els.vibeChips.appendChild(chip);
  });

  if (!adding) {
    const addBtn = document.createElement('button');
    addBtn.type = 'button';
    addBtn.className = 'vibe-add-btn';
    addBtn.textContent = '+';
    addBtn.title = t('addMoodTitle');
    addBtn.setAttribute('aria-label', t('addMoodTitle'));
    addBtn.addEventListener('click', () => renderVibeChips(true));
    els.vibeChips.appendChild(addBtn);
    return;
  }

  const form = document.createElement('form');
  form.className = 'vibe-add-editor';

  const input = document.createElement('input');
  input.type = 'text';
  input.className = 'vibe-add-input';
  input.maxLength = 40;
  input.placeholder = t('addMoodPlaceholder');

  const saveBtn = document.createElement('button');
  saveBtn.type = 'submit';
  saveBtn.className = 'vibe-add-save';
  saveBtn.textContent = t('saveMoodBtn');

  const cancelBtn = document.createElement('button');
  cancelBtn.type = 'button';
  cancelBtn.className = 'vibe-chip-remove';
  cancelBtn.textContent = '×';
  cancelBtn.title = t('collapseBtn');
  cancelBtn.setAttribute('aria-label', t('collapseBtn'));
  cancelBtn.addEventListener('click', () => renderVibeChips(false));

  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      renderVibeChips(false);
    }
  });

  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const val = input.value.trim().slice(0, 40);
    if (val) {
      const exists = store.prefs.vibes.some((v) => v.toLowerCase() === val.toLowerCase());
      if (!exists) {
        store.prefs.vibes = [...store.prefs.vibes, val].slice(0, 16);
        persistState(true);
      }
    }
    renderVibeChips(false);
  });

  form.append(input, saveBtn, cancelBtn);
  els.vibeChips.appendChild(form);
  requestAnimationFrame(() => input.focus());
}

function bindHoverResolve(el, track) {
  if (!el || !track?.id) return;
  el.addEventListener(
    'pointerdown',
    (e) => {
      if (e.button !== 0 && e.pointerType === 'mouse') return;
      if (e.target.closest('button, .artist-link, .album-link')) return;
      if (getCurrentTrack()?.id === track.id) return;
      const fmt = store.prefs.streamFormat || 'aac';
      const key = `${track.id}:${fmt}`;
      const now = Date.now();
      const prevAt = preResolvedKeys.get(key) || 0;
      if (now - prevAt < PRE_RESOLVE_TTL_MS) return;
      if (now - lastPointerResolveAt < 400) return;
      lastPointerResolveAt = now;
      if (preResolvedKeys.size > 120) {
        preResolvedKeys.clear();
      }
      preResolvedKeys.set(key, now);
      api.prefetchTracks([], fmt, [track]);
    },
    { passive: true }
  );
}

function createTrackCardEl(track, currentId, showPlayCount = false) {
  const card = document.createElement('div');
  card.className = `mini-card${currentId === track.id ? ' is-playing' : ''}`;
  card.dataset.id = track.id;
  card.setAttribute('role', 'button');
  card.setAttribute('tabindex', '0');
  const thumbSrc = resolveArtUrl(track.thumbnail || track.highResThumbnail);
  const playMeta = showPlayCount && track._playCount >= 2
    ? `<span class="mini-card-plays"> • ${escapeHtml(t('replayPlaysCount', { count: track._playCount }))}</span>`
    : '';
  card.innerHTML = `
    <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy" decoding="async">
    <div class="mini-card-text">
      <p class="mini-card-title">${escapeHtml(track.title)}</p>
      <p class="mini-card-sub">${buildArtistLinksHtml(track)}${playMeta}</p>
    </div>
  `;
  bindImageFallback(card.querySelector('img'));
  attachArtistLinkHandlers(card);

  const activate = () => playTrack(track);
  card.addEventListener('click', (e) => {
    if (e.target.closest('.artist-link')) return;
    activate();
  });
  card.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.target.closest('.artist-link')) {
      e.preventDefault();
      activate();
    }
  });
  bindHoverResolve(card, track);
  return card;
}

function setShelfEndLoading(container, loading) {
  const existing = container.querySelector('.shelf-end-loader');
  if (!loading) {
    if (existing) existing.remove();
    return;
  }
  if (!existing) {
    const loader = document.createElement('div');
    loader.className = 'shelf-end-loader';
    loader.setAttribute('aria-hidden', 'true');
    loader.innerHTML = '<span class="spinner"></span>';
    container.appendChild(loader);
  }
}

function appendCardsToShelf(container, tracks, { showPlayCount = false } = {}) {
  const currentId = getCurrentTrack()?.id;
  const loader = container.querySelector('.shelf-end-loader');
  tracks.forEach((track) => {
    const card = createTrackCardEl(track, currentId, showPlayCount);
    if (loader) {
      container.insertBefore(card, loader);
    } else {
      container.appendChild(card);
    }
  });
}

function renderCardGridShelf(
  container,
  sectionEl,
  tracks,
  limit = 6,
  { showPlayCount = false, force = false } = {}
) {
  if (!tracks || tracks.length === 0) {
    container.dataset.sig = '';
    sectionEl.classList.add('hidden');
    return;
  }
  const sliced = tracks.slice(0, limit);
  const sig = sliced
    .map((tr) => `${tr.id}:${showPlayCount ? tr._playCount || 0 : 0}`)
    .join('|') + `::${store.prefs.language}`;

  const currentId = getCurrentTrack()?.id;
  sectionEl.classList.remove('hidden');

  if (!force && container.dataset.sig === sig && container.children.length === sliced.length) {
    Array.from(container.children).forEach((card) => {
      card.classList.toggle('is-playing', Boolean(currentId && card.dataset.id === currentId));
    });
    return;
  }
  container.dataset.sig = sig;
  container.innerHTML = '';
  sliced.forEach((track) => {
    container.appendChild(createTrackCardEl(track, currentId, showPlayCount));
  });
}

function recordRecentShownTracks(tracks) {
  for (const tr of tracks || []) {
    if (!tr?.id) continue;
    const idx = recentShownIds.indexOf(tr.id);
    if (idx >= 0) recentShownIds.splice(idx, 1);
    recentShownIds.unshift(tr.id);
  }
  if (recentShownIds.length > 120) {
    recentShownIds.length = 120;
  }
}

function slugifyTopicId(label) {
  const clean = String(label || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
  return `vibe_${clean || Date.now()}`;
}

function buildMergedTopics() {
  const hiddenSet = new Set(
    (store.prefs.hiddenTopics || []).map((s) => String(s || '').trim().toLowerCase()).filter(Boolean)
  );
  const isHidden = (id, label) =>
    hiddenSet.has(String(id || '').toLowerCase()) || hiddenSet.has(String(label || '').toLowerCase());

  const merged = [];
  const seenLabels = new Set();
  const seenIds = new Set();

  for (const tp of topicShelves || []) {
    if (!tp?.id || !tp?.label || isHidden(tp.id, tp.label)) continue;
    const lKey = tp.label.toLowerCase();
    if (seenIds.has(tp.id) || seenLabels.has(lKey)) continue;
    seenIds.add(tp.id);
    seenLabels.add(lKey);
    merged.push(tp);
  }

  for (const raw of store.prefs.customTopics || []) {
    const label = String(raw || '').trim();
    if (!label) continue;
    const lKey = label.toLowerCase();
    if (seenLabels.has(lKey) || isHidden(lKey, label)) continue;
    const id = slugifyTopicId(label);
    if (seenIds.has(id)) continue;
    seenIds.add(id);
    seenLabels.add(lKey);
    merged.push({
      id,
      label,
      query: `${label} songs`,
      tracks: [],
      nextCursor: null,
      hasMore: false,
    });
  }
  return merged;
}

async function selectTopic(topic, { force = false } = {}) {
  if (!topic?.id) return;
  activeTopicId = topic.id;
  els.homeTopicPills.querySelectorAll('.topic-chip').forEach((chip) => {
    const active = chip.dataset.topicId === activeTopicId;
    chip.classList.toggle('active', active);
    const labelBtn = chip.querySelector('.topic-chip-label');
    if (labelBtn) labelBtn.setAttribute('aria-selected', String(active));
  });

  const cached = topicTracksCache.get(topic.id);
  if (cached && cached.tracks.length > 0 && !force) {
    els.homeTopicGrid.classList.remove('is-loading-topic');
    els.homeTopicGrid.scrollLeft = 0;
    renderCardGridShelf(els.homeTopicGrid, els.homeTopicsSection, cached.tracks, cached.tracks.length, { force });
    els.playTopicBtn.classList.remove('hidden');
    return;
  }
  if (cached && cached.tracks.length > 0 && force && !cached.refreshNeeded) {
    els.homeTopicGrid.classList.remove('is-loading-topic');
    els.homeTopicGrid.scrollLeft = 0;
    renderCardGridShelf(els.homeTopicGrid, els.homeTopicsSection, cached.tracks, cached.tracks.length, { force: true });
    els.playTopicBtn.classList.remove('hidden');
    return;
  }

  if (topicAbortCtrl) topicAbortCtrl.abort();
  topicAbortCtrl = new AbortController();
  const requestedId = topic.id;
  els.homeTopicGrid.classList.add('is-loading-topic');

  try {
    const data = await api.fetchTopicTracks({
      id: topic.id,
      query: topic.query,
      params: topic.params || '',
      skippedIds: store.skippedIds,
      refresh: Boolean(cached?.refreshNeeded),
      signal: topicAbortCtrl.signal,
    });
    const tracks = data.tracks || [];
    if (tracks.length > 0) {
      topicTracksCache.set(requestedId, {
        tracks,
        nextCursor: data.nextCursor || null,
        hasMore: Boolean(data.hasMore && data.nextCursor),
        loading: false,
        refreshNeeded: false,
      });
    }
    if (activeTopicId !== requestedId) return;
    els.homeTopicGrid.classList.remove('is-loading-topic');
    els.homeTopicGrid.scrollLeft = 0;
    if (tracks.length > 0) {
      renderCardGridShelf(els.homeTopicGrid, els.homeTopicsSection, tracks, tracks.length, { force: true });
      els.playTopicBtn.classList.remove('hidden');
    } else {
      els.homeTopicGrid.dataset.sig = '';
      els.homeTopicGrid.innerHTML = `<div class="status-empty">${escapeHtml(t('topicEmpty'))}</div>`;
      els.playTopicBtn.classList.add('hidden');
    }
  } catch (err) {
    if (err.name === 'AbortError') return;
    if (activeTopicId !== requestedId) return;
    els.homeTopicGrid.classList.remove('is-loading-topic');
    els.homeTopicGrid.dataset.sig = '';
    els.homeTopicGrid.innerHTML = `<div class="status-empty">${escapeHtml(t('topicEmpty'))}</div>`;
    els.playTopicBtn.classList.add('hidden');
  }
}

async function loadMoreTopicTracks() {
  const entry = topicTracksCache.get(activeTopicId);
  if (!entry || entry.loading || !entry.hasMore || !entry.nextCursor) return;
  const targetTopicId = activeTopicId;
  entry.loading = true;
  setShelfEndLoading(els.homeTopicGrid, true);

    try {
      const topicObj = buildMergedTopics().find((tp) => tp.id === targetTopicId);
      const data = await api.fetchTopicTracks({
        id: targetTopicId,
        params: topicObj?.params || '',
        cursor: entry.nextCursor,
        skippedIds: store.skippedIds,
      });
    const existingIds = new Set(entry.tracks.map((tr) => tr.id));
    const added = (data.tracks || []).filter((tr) => tr?.id && !existingIds.has(tr.id));
    entry.tracks.push(...added);
    entry.nextCursor = data.nextCursor || null;
    entry.hasMore = Boolean(data.hasMore && data.nextCursor && added.length > 0);
    if (activeTopicId === targetTopicId && added.length > 0) {
      appendCardsToShelf(els.homeTopicGrid, added);
      els.homeTopicGrid.dataset.sig = '';
    }
  } catch {
    entry.hasMore = false;
  } finally {
    entry.loading = false;
    if (activeTopicId === targetTopicId) {
      setShelfEndLoading(els.homeTopicGrid, false);
    }
  }
}

function renderTopicsShelf({ force = false, adding = false } = {}) {
  const merged = buildMergedTopics();
  if (merged.length === 0 && !adding && (topicShelves.length === 0 && (store.prefs.customTopics || []).length === 0)) {
    els.homeTopicsSection.classList.add('hidden');
    return;
  }

  const activeTopic = merged.find((tp) => tp.id === activeTopicId) || merged[0] || null;
  activeTopicId = activeTopic ? activeTopic.id : '';

  const pillsSig = merged.map((tp) => `${tp.id}:${tp.label}`).join('|') + `::${adding ? 1 : 0}::${store.prefs.language}`;
  if (force || adding || els.homeTopicPills.dataset.sig !== pillsSig) {
    // Append any user-added custom topics / unlocked catalog
    els.homeTopicPills.dataset.sig = pillsSig;
    els.homeTopicPills.innerHTML = '';

    merged.forEach((tp) => {
      const chip = document.createElement('div');
      chip.className = `topic-chip${tp.id === activeTopicId ? ' active' : ''}`;
      chip.dataset.topicId = tp.id;

      const labelBtn = document.createElement('button');
      labelBtn.type = 'button';
      labelBtn.className = 'topic-chip-label';
      labelBtn.setAttribute('role', 'tab');
      labelBtn.setAttribute('aria-selected', String(tp.id === activeTopicId));
      labelBtn.textContent = tp.label;
      labelBtn.addEventListener('click', () => selectTopic(tp, { force: true }));

      const removeBtn = document.createElement('button');
      removeBtn.type = 'button';
      removeBtn.className = 'vibe-chip-remove';
      removeBtn.textContent = '×';
      removeBtn.title = t('removeTopicTitle');
      removeBtn.setAttribute('aria-label', `${t('removeTopicTitle')}: ${tp.label}`);
      removeBtn.addEventListener('click', (e) => {
        e.stopPropagation();
        const labelLower = tp.label.toLowerCase();
        store.prefs.customTopics = (store.prefs.customTopics || []).filter(
          (item) => item.toLowerCase() !== labelLower
        );
        const hidden = new Set(store.prefs.hiddenTopics || []);
        hidden.add(tp.id);
        hidden.add(labelLower);
        store.prefs.hiddenTopics = Array.from(hidden).slice(0, 64);
        topicShelves = topicShelves.filter((x) => x.id !== tp.id);
        topicTracksCache.delete(tp.id);
        if (activeTopicId === tp.id) {
          activeTopicId = '';
        }
        persistState(true);
        renderTopicsShelf({ force: true });
      });

      chip.append(labelBtn, removeBtn);
      els.homeTopicPills.appendChild(chip);
    });

    if (!adding) {
      if (topicsCatalogPager.hasMore) {
        const moreTopicsBtn = document.createElement('button');
        moreTopicsBtn.id = 'home-topic-more-btn';
        moreTopicsBtn.type = 'button';
        moreTopicsBtn.className = 'topic-more-btn';
        moreTopicsBtn.textContent = topicsCatalogPager.loading ? t('loadingMore') : t('topicsLoadMoreBtn');
        moreTopicsBtn.disabled = topicsCatalogPager.loading;
        moreTopicsBtn.addEventListener('click', loadMoreTopicsCatalog);
        els.homeTopicPills.appendChild(moreTopicsBtn);
      }
      const addBtn = document.createElement('button');
      addBtn.type = 'button';
      addBtn.className = 'vibe-add-btn';
      addBtn.textContent = '+';
      addBtn.title = t('addTopicTitle');
      addBtn.setAttribute('aria-label', t('addTopicTitle'));
      addBtn.addEventListener('click', () => renderTopicsShelf({ force: true, adding: true }));
      els.homeTopicPills.appendChild(addBtn);
    } else {
      const form = document.createElement('form');
      form.className = 'vibe-add-editor';

      const input = document.createElement('input');
      input.type = 'text';
      input.className = 'vibe-add-input';
      input.maxLength = 40;
      input.placeholder = t('addTopicPlaceholder');

      const saveBtn = document.createElement('button');
      saveBtn.type = 'submit';
      saveBtn.className = 'vibe-add-save';
      saveBtn.textContent = t('saveMoodBtn');

      const cancelBtn = document.createElement('button');
      cancelBtn.type = 'button';
      cancelBtn.className = 'vibe-chip-remove';
      cancelBtn.textContent = '×';
      cancelBtn.title = t('collapseBtn');
      cancelBtn.setAttribute('aria-label', t('collapseBtn'));
      cancelBtn.addEventListener('click', () => renderTopicsShelf({ force: true, adding: false }));

      input.addEventListener('keydown', (e) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          renderTopicsShelf({ force: true, adding: false });
        }
      });

      form.addEventListener('submit', (e) => {
        e.preventDefault();
        const val = input.value.trim().slice(0, 40);
        if (val) {
          const lower = val.toLowerCase();
          store.prefs.hiddenTopics = (store.prefs.hiddenTopics || []).filter(
            (h) => h.toLowerCase() !== lower && h.toLowerCase() !== slugifyTopicId(val)
          );
          const custom = store.prefs.customTopics || [];
          if (!custom.some((c) => c.toLowerCase() === lower)) {
            store.prefs.customTopics = [...custom, val].slice(0, 32);
          }
          persistState(true);
          const updated = buildMergedTopics();
          const match = updated.find((tp) => tp.label.toLowerCase() === lower) || {
            id: slugifyTopicId(val),
            label: val,
            query: `${val} songs`,
            tracks: [],
          };
          activeTopicId = match.id;
          renderTopicsShelf({ force: true, adding: false });
          selectTopic(match, { force: true });
          return;
        }
        renderTopicsShelf({ force: true, adding: false });
      });

      form.append(input, saveBtn, cancelBtn);
      els.homeTopicPills.appendChild(form);
      requestAnimationFrame(() => {
        els.homeTopicPills.scrollLeft = els.homeTopicPills.scrollWidth;
        input.focus();
      });
    }
  } else {
    els.homeTopicPills.querySelectorAll('.topic-chip').forEach((chip) => {
      const active = chip.dataset.topicId === activeTopicId;
      chip.classList.toggle('active', active);
      const labelBtn = chip.querySelector('.topic-chip-label');
      if (labelBtn) labelBtn.setAttribute('aria-selected', String(active));
    });
  }

  els.homeTopicsSection.classList.remove('hidden');
  if (!activeTopic) {
    els.homeTopicGrid.dataset.sig = '';
    els.homeTopicGrid.innerHTML = `<div class="status-empty">${escapeHtml(t('topicEmpty'))}</div>`;
    els.playTopicBtn.classList.add('hidden');
    return;
  }

  const cachedEntry = topicTracksCache.get(activeTopic.id);
  const tracks = cachedEntry?.tracks || activeTopic.tracks || [];
  if (tracks.length > 0) {
    if (!cachedEntry) {
      topicTracksCache.set(activeTopic.id, {
        tracks,
        nextCursor: activeTopic.nextCursor || null,
        hasMore: Boolean(activeTopic.hasMore && activeTopic.nextCursor),
        loading: false,
      });
    }
    renderCardGridShelf(els.homeTopicGrid, els.homeTopicsSection, tracks, tracks.length, { force });
    els.playTopicBtn.classList.remove('hidden');
  } else if (!adding) {
    selectTopic(activeTopic, { force });
  }
}

function createArtistCardEl(ar) {
  const card = document.createElement('div');
  card.className = 'artist-card';
  card.setAttribute('role', 'button');
  card.setAttribute('tabindex', '0');
  const followed = isArtistFollowed(ar.id, ar.name);
  const thumbSrc = resolveArtUrl(ar.thumbnail);
  const metaText = ar.subscribers || t('artistTag');
  card.innerHTML = `
    <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy">
    <p class="artist-card-name">${escapeHtml(ar.name)}</p>
    <p class="artist-card-meta">${escapeHtml(metaText)}</p>
    <button class="artist-card-follow${followed ? ' following' : ''}" type="button" data-artist-id="${escapeHtml(ar.id || '')}" data-artist-name="${escapeHtml(ar.name)}">${escapeHtml(followed ? t('followingArtistBtn') : t('followArtistBtn'))}</button>
  `;
  bindImageFallback(card.querySelector('img'));

  const followBtn = card.querySelector('.artist-card-follow');
  followBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    const nowFollowed = toggleFollowArtist(ar);
    syncArtistFollowButtons();
    syncArtistFollowButton();
    renderLibrary();
    showToast(t(nowFollowed ? 'toastArtistFollowed' : 'toastArtistUnfollowed', { name: ar.name }));
  });

  const open = () => openArtistView({ id: ar.id || '', name: ar.name });
  card.addEventListener('click', (e) => {
    if (e.target.closest('.artist-card-follow')) return;
    open();
  });
  card.addEventListener('keydown', (e) => {
    if ((e.key === 'Enter' || e.key === ' ') && !e.target.closest('.artist-card-follow')) {
      e.preventDefault();
      open();
    }
  });
  return card;
}

function appendArtistCards(container, artists) {
  const loader = container.querySelector('.shelf-end-loader');
  artists.forEach((ar) => {
    const card = createArtistCardEl(ar);
    if (loader) {
      container.insertBefore(card, loader);
    } else {
      container.appendChild(card);
    }
  });
}

function syncArtistFollowButtons() {
  els.homeArtistsGrid.querySelectorAll('.artist-card-follow').forEach((btn) => {
    const id = btn.dataset.artistId || '';
    const name = btn.dataset.artistName || '';
    const followed = isArtistFollowed(id, name);
    btn.classList.toggle('following', followed);
    btn.textContent = followed ? t('followingArtistBtn') : t('followArtistBtn');
  });
}

function renderArtistsShelf({ force = false } = {}) {
  if (!artistsForYou || artistsForYou.length === 0) {
    els.homeArtistsGrid.dataset.sig = '';
    els.homeArtistsSection.classList.add('hidden');
    return;
  }
  const sig = artistsForYou.map((a) => `${a.id}:${a.name}:${a.thumbnail}`).join('|') + `::${store.prefs.language}`;
  els.homeArtistsSection.classList.remove('hidden');

  if (!force && els.homeArtistsGrid.dataset.sig === sig && els.homeArtistsGrid.children.length === artistsForYou.length) {
    syncArtistFollowButtons();
    return;
  }
  els.homeArtistsGrid.dataset.sig = sig;
  els.homeArtistsGrid.innerHTML = '';
  artistsForYou.forEach((ar) => {
    els.homeArtistsGrid.appendChild(createArtistCardEl(ar));
  });
}

function loadMoreReplayShelf() {
  if (replayPager.visibleCount >= replayPager.allTracks.length) return;
  const nextBatch = replayPager.allTracks.slice(replayPager.visibleCount, replayPager.visibleCount + 10);
  if (nextBatch.length === 0) return;
  replayPager.visibleCount += nextBatch.length;
  appendCardsToShelf(els.homeReplayGrid, nextBatch, { showPlayCount: true });
  els.homeReplayGrid.dataset.sig = '';
}

async function loadMoreHitsShelf() {
  if (hitsPager.loading || !hitsPager.hasMore || !hitsPager.cursor) return;
  hitsPager.loading = true;
  setShelfEndLoading(els.homeHitsGrid, true);
  try {
    const data = await api.fetchMoreHits({ cursor: hitsPager.cursor });
    const added = (data.tracks || []).filter((tr) => tr?.id && !hitsPager.seenIds.has(tr.id));
    added.forEach((tr) => hitsPager.seenIds.add(tr.id));
    todaysHits.push(...added);
    hitsPager.cursor = data.nextCursor || null;
    hitsPager.hasMore = Boolean(data.hasMore && data.nextCursor && added.length > 0);
    if (added.length > 0) {
      appendCardsToShelf(els.homeHitsGrid, added);
      els.homeHitsGrid.dataset.sig = '';
    }
  } catch {
    hitsPager.hasMore = false;
  } finally {
    hitsPager.loading = false;
    setShelfEndLoading(els.homeHitsGrid, false);
  }
}

async function loadMoreArtistsShelf() {
  if (artistsPager.loading || !artistsPager.hasMore || !artistsPager.cursor) return;
  artistsPager.loading = true;
  setShelfEndLoading(els.homeArtistsGrid, true);
  try {
    const data = await api.fetchMoreArtistsForYou({ cursor: artistsPager.cursor });
    const added = (data.artists || []).filter((ar) => {
      const key = String(ar?.name || '').trim().toLowerCase();
      if (!key || artistsPager.seenNames.has(key)) return false;
      artistsPager.seenNames.add(key);
      return true;
    });
    artistsForYou.push(...added);
    artistsPager.cursor = data.nextCursor || null;
    artistsPager.hasMore = Boolean(data.hasMore && data.nextCursor && added.length > 0);
    if (added.length > 0) {
      appendArtistCards(els.homeArtistsGrid, added);
      els.homeArtistsGrid.dataset.sig = '';
    }
  } catch {
    artistsPager.hasMore = false;
  } finally {
    artistsPager.loading = false;
    setShelfEndLoading(els.homeArtistsGrid, false);
  }
}

async function loadMoreTopicsCatalog() {
  if (topicsCatalogPager.loading || !topicsCatalogPager.hasMore) return;
  topicsCatalogPager.loading = true;
  const moreBtn = els.homeTopicPills.querySelector('.topic-more-btn');
  if (moreBtn) {
    moreBtn.disabled = true;
    moreBtn.textContent = t('loadingMore');
  }
  try {
    const excludeIds = buildMergedTopics().map((tp) => tp.id);
    const data = await api.fetchTopicsCatalog({
      offset: topicsCatalogPager.offset,
      excludeIds,
      hiddenTopics: store.prefs.hiddenTopics,
    });
    const added = (data.topics || []).filter(
      (tp) => tp?.id && !topicShelves.some((existing) => existing.id === tp.id)
    );
    topicShelves.push(...added);
    topicsCatalogPager.offset = Number(data.nextOffset) || topicsCatalogPager.offset + added.length;
    topicsCatalogPager.hasMore = Boolean(data.hasMore && added.length > 0);
    renderTopicsShelf({ force: true });
  } catch {
    topicsCatalogPager.hasMore = false;
    renderTopicsShelf({ force: true });
  } finally {
    topicsCatalogPager.loading = false;
  }
}

async function loadMoreSmartRecommendations() {
  if (smartPager.loading || !smartPager.hasMore || !smartPager.cursor) return;
  smartPager.loading = true;
  setShelfEndLoading(els.homeSmartGrid, true);
  try {
    const data = await api.fetchMoreRecommendations({ cursor: smartPager.cursor, limit: 12 });
    const added = (data.tracks || []).filter((tr) => tr?.id && !smartPager.seenIds.has(tr.id));
    added.forEach((tr) => smartPager.seenIds.add(tr.id));
    smartRecommendations.push(...added);
    recordRecentShownTracks(added);
    smartPager.cursor = data.nextCursor || null;
    smartPager.hasMore = Boolean(data.hasMore && data.nextCursor && added.length > 0);
    if (added.length > 0) {
      appendCardsToShelf(els.homeSmartGrid, added);
      els.homeSmartGrid.dataset.sig = '';
    }
  } catch {
    smartPager.hasMore = false;
  } finally {
    smartPager.loading = false;
    setShelfEndLoading(els.homeSmartGrid, false);
  }
}

function createHomePlaylistCardEl(pl) {
  const card = document.createElement('div');
  card.className = 'mini-card';
  card.setAttribute('role', 'button');
  card.setAttribute('tabindex', '0');
  const thumbSrc = resolveArtUrl(pl.highResThumbnail || pl.thumbnail);
  card.innerHTML = `
    <div class="mix-card-cover-wrap">
      <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy" decoding="async">
    </div>
    <div class="mini-card-text">
      <p class="mini-card-title">${escapeHtml(pl.title || pl.name || 'Mix')}</p>
      <p class="mini-card-sub">${escapeHtml(pl.subtitle || t('breadcrumbPlaylist'))}</p>
    </div>
  `;
  bindImageFallback(card.querySelector('img'));
  const open = () => openPlaylistView({
    id: `ytpl_${pl.id}`,
    remoteId: pl.id,
    source: 'youtube',
    name: pl.title || pl.name || 'Mix',
    subtitle: pl.subtitle || '',
    thumbnail: pl.highResThumbnail || pl.thumbnail || '',
    tracks: [],
  });
  card.addEventListener('click', open);
  card.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      open();
    }
  });
  return card;
}

function createHomeAlbumCardEl(al) {
  const card = document.createElement('div');
  card.className = 'mini-card';
  card.setAttribute('role', 'button');
  card.setAttribute('tabindex', '0');
  const thumbSrc = resolveArtUrl(al.thumbnail);
  card.innerHTML = `
    <div class="mix-card-cover-wrap">
      <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy" decoding="async">
    </div>
    <div class="mini-card-text">
      <p class="mini-card-title">${escapeHtml(al.title || 'Album')}</p>
      <p class="mini-card-sub">${escapeHtml(al.subtitle || al.artist || t('albumTag'))}</p>
    </div>
  `;
  bindImageFallback(card.querySelector('img'));
  const open = () => openAlbumView({ id: al.id, title: al.title, thumbnail: al.thumbnail });
  card.addEventListener('click', open);
  card.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      open();
    }
  });
  return card;
}

function appendHomeSectionEl(sec) {
  const tracks = Array.isArray(sec.tracks) ? sec.tracks : [];
  const playlists = Array.isArray(sec.playlists) ? sec.playlists : [];
  const albums = Array.isArray(sec.albums) ? sec.albums : [];
  if (tracks.length === 0 && playlists.length === 0 && albums.length === 0) return;

  const section = document.createElement('div');
  section.className = 'home-shelf';

  const header = document.createElement('div');
  header.className = 'shelf-header';
  const h2 = document.createElement('h2');
  h2.textContent = sec.title || t('homeDynamicTitleFallback');
  header.appendChild(h2);

  if (tracks.length > 0) {
    const playBtn = document.createElement('button');
    playBtn.type = 'button';
    playBtn.className = 'text-link';
    playBtn.textContent = t('playAll');
    playBtn.addEventListener('click', () => playTrackFromList(tracks, 0));
    header.appendChild(playBtn);
  }

  const row = document.createElement('div');
  row.className = 'card-shelf-row';
  const currentId = getCurrentTrack()?.id;
  for (const pl of playlists) {
    row.appendChild(createHomePlaylistCardEl(pl));
  }
  for (const al of albums) {
    row.appendChild(createHomeAlbumCardEl(al));
  }
  for (const tr of tracks) {
    row.appendChild(createTrackCardEl(tr, currentId, false));
  }

  section.append(header, row);
  els.homeDynamicSections.appendChild(section);
}

function renderDynamicHomeSections({ force = false } = {}) {
  const list = Array.isArray(homeSections) ? homeSections : [];
  const sig = list.map((s) => `${s.title}:${(s.playlists || []).length}:${(s.tracks || []).length}:${(s.albums || []).length}`).join('|');
  if (force || els.homeDynamicSections.dataset.sig !== sig) {
    els.homeDynamicSections.dataset.sig = sig;
    els.homeDynamicSections.innerHTML = '';
    for (const sec of list) {
      appendHomeSectionEl(sec);
    }
  }
  els.homeDynamicSentinelWrap.classList.toggle('hidden', !(homeSectionsPager.hasMore && homeSectionsPager.cursor));
  els.homeDynamicLoader.classList.toggle('hidden', !homeSectionsPager.loading);
}

async function loadMoreHomeSectionsShelf() {
  if (homeSectionsPager.loading || !homeSectionsPager.hasMore || !homeSectionsPager.cursor) return;
  homeSectionsPager.loading = true;
  els.homeDynamicLoader.classList.remove('hidden');
  try {
    const data = await api.fetchMoreHomeSections({ cursor: homeSectionsPager.cursor });
    const added = (data.sections || []).filter((sec) => {
      const key = String(sec?.title || '').trim().toLowerCase();
      if (!key || homeSectionsPager.seenTitles.has(key)) return false;
      homeSectionsPager.seenTitles.add(key);
      return true;
    });
    homeSections.push(...added);
    homeSectionsPager.cursor = data.nextCursor || null;
    homeSectionsPager.hasMore = Boolean(data.hasMore && data.nextCursor && added.length > 0);
    for (const sec of added) {
      appendHomeSectionEl(sec);
    }
    els.homeDynamicSections.dataset.sig = '';
  } catch {
    homeSectionsPager.hasMore = false;
  } finally {
    homeSectionsPager.loading = false;
    els.homeDynamicLoader.classList.add('hidden');
    els.homeDynamicSentinelWrap.classList.toggle('hidden', !(homeSectionsPager.hasMore && homeSectionsPager.cursor));
  }
}

function loadMoreFavoritesShelf() {
  if (favoritesHomePager.visibleCount >= store.likes.length) return;
  const nextBatch = store.likes.slice(favoritesHomePager.visibleCount, favoritesHomePager.visibleCount + 10);
  if (nextBatch.length === 0) return;
  favoritesHomePager.visibleCount += nextBatch.length;
  appendCardsToShelf(els.homeFavoritesGrid, nextBatch);
  els.homeFavoritesGrid.dataset.sig = '';
}

function syncYouTubeAccountUI() {
  const acct = store.ytAccount || {};
  const signedIn = Boolean(acct.signedIn);

  els.ytAccountBtn.classList.toggle('is-connected', signedIn);
  els.ytAccountBtnLabel.textContent = signedIn
    ? (acct.accountName || t('ytConnectedShort'))
    : t('ytSignInShort');
  if (signedIn && acct.accountAvatar) {
    els.ytAccountAvatar.src = api.buildArtworkProxyUrl(acct.accountAvatar);
    els.ytAccountAvatar.classList.remove('hidden');
    els.ytAccountDot.classList.add('hidden');
  } else {
    els.ytAccountAvatar.classList.add('hidden');
    els.ytAccountDot.classList.remove('hidden');
  }

  if (signedIn) {
    els.ytAccountName.textContent = acct.accountName || t('ytConnectedFallback');
    const syncTimeText = acct.lastSyncedAtMs
      ? t('ytLastSynced', { time: new Date(acct.lastSyncedAtMs).toLocaleTimeString() })
      : t('ytSyncDesc');
    els.ytAccountSub.textContent = acct.accountHandle
      ? `${acct.accountHandle} • ${syncTimeText}`
      : syncTimeText;
    if (acct.accountAvatar) {
      els.ytModalAvatar.src = api.buildArtworkProxyUrl(acct.accountAvatar);
      els.ytModalAvatar.classList.remove('hidden');
      els.ytModalAvatarFallback.classList.add('hidden');
    } else {
      els.ytModalAvatar.classList.add('hidden');
      els.ytModalAvatarFallback.classList.remove('hidden');
    }
  } else {
    els.ytAccountName.textContent = t('ytNotSignedIn');
    els.ytAccountSub.textContent = t('ytSyncDesc');
    els.ytModalAvatar.classList.add('hidden');
    els.ytModalAvatarFallback.classList.remove('hidden');
  }

  els.ytSigninBtn.classList.toggle('hidden', signedIn);
  els.ytSyncNowBtn.classList.toggle('hidden', !signedIn);
  els.ytSignoutBtn.classList.toggle('hidden', !signedIn);
  if (signedIn) {
    els.ytCompleteLoginBtn.classList.add('hidden');
  }
}

async function runYouTubeSync({ silent = false, refreshRecommendations = true } = {}) {
  if (ytSyncRunning) return false;
  ytSyncRunning = true;
  els.ytSyncNowBtn.disabled = true;
  els.ytSyncNowBtn.textContent = t('ytSyncingBtn');
  try {
    const res = await api.syncYouTubeData();
    const counts = mergeYouTubeSyncData(res);
    if (Array.isArray(res.homeSections)) {
      homeSections = res.homeSections;
      homeSectionsPager.cursor = res.homeSectionsCursor || null;
      homeSectionsPager.hasMore = Boolean(res.homeSectionsHasMore && res.homeSectionsCursor);
      homeSectionsPager.loading = false;
      homeSectionsPager.seenTitles = new Set(homeSections.map((s) => String(s?.title || '').trim().toLowerCase()));
    }
    syncYouTubeAccountUI();
    if (refreshRecommendations) {
      await loadSmartRecommendations({ showFeedback: false, refresh: true, skipRender: true });
    }
    renderLibrary();
    renderHomeShelves({ force: true, randomizeReplay: refreshRecommendations });
    if (!silent) {
      showToast(t('toastYtSynced', {
        likes: counts.likesCount,
        history: counts.historyCount,
        playlists: counts.playlistsCount,
      }));
    }
    return true;
  } catch (err) {
    if (!silent) {
      showToast(t('toastYtSyncErr', { err: err.message || String(err) }));
    }
    return false;
  } finally {
    ytSyncRunning = false;
    els.ytSyncNowBtn.disabled = false;
    els.ytSyncNowBtn.textContent = t('ytSyncNowBtn');
  }
}

function renderHomeShelves({ force = false, randomizeReplay = false } = {}) {
  const allReplay = getListenAgainTracks(60, { randomize: randomizeReplay });
  replayPager.allTracks = allReplay;
  if (force || replayPager.visibleCount < 10) {
    replayPager.visibleCount = Math.min(10, allReplay.length);
  }
  const visibleReplay = allReplay.slice(0, Math.max(10, replayPager.visibleCount));
  renderCardGridShelf(els.homeReplayGrid, els.homeReplaySection, visibleReplay, visibleReplay.length, {
    showPlayCount: true,
    force,
  });
  renderCardGridShelf(els.homeHitsGrid, els.homeHitsSection, todaysHits, todaysHits.length, { force });
  renderCardGridShelf(els.homeSmartGrid, els.homeSmartSection, smartRecommendations, smartRecommendations.length, { force });

  renderTopicsShelf({ force });
  renderArtistsShelf({ force });
  renderDynamicHomeSections({ force });

  if (force || favoritesHomePager.visibleCount < 10) {
    favoritesHomePager.visibleCount = Math.min(10, store.likes.length);
  }
  const visibleLikes = store.likes.slice(0, Math.max(10, favoritesHomePager.visibleCount));
  renderCardGridShelf(els.homeFavoritesGrid, els.homeFavoritesSection, visibleLikes, visibleLikes.length, { force });
}

function buildSeedHistoryForRecommendations() {
  const seen = new Set();
  const combined = [];
  const topStats = Object.values(store.playStats || {})
    .filter((e) => e?.track?.id)
    .sort((a, b) => (b.count - a.count) || (b.lastPlayedAt - a.lastPlayedAt));

  for (const entry of topStats) {
    if (seen.has(entry.track.id)) continue;
    seen.add(entry.track.id);
    combined.push(entry.track);
    if (combined.length >= 25) break;
  }
  for (const t of store.history) {
    if (!t?.id || seen.has(t.id)) continue;
    seen.add(t.id);
    combined.push(t);
    if (combined.length >= 60) break;
  }
  return combined;
}

async function loadSmartRecommendations({ showFeedback = false, refresh = false, fast = false, skipRender = false } = {}) {
  if (refresh) {
    if (topicAbortCtrl) topicAbortCtrl.abort();
    topicTracksCache.clear();
    topicsCatalogPager.offset = 0;
    topicsCatalogPager.hasMore = true;
    topicsCatalogPager.loading = false;
  }
  if (recsAbortCtrl) recsAbortCtrl.abort();
  const ctrl = new AbortController();
  recsAbortCtrl = ctrl;
  try {
    const data = await api.fetchSmartRecommendations({
      history: buildSeedHistoryForRecommendations(),
      likes: store.likes,
      followedArtists: store.followedArtists,
      vibes: store.prefs.vibes,
      customTopics: store.prefs.customTopics,
      hiddenTopics: store.prefs.hiddenTopics,
      skippedIds: store.skippedIds,
      recentShownIds,
      playStats: store.playStats,
      refresh,
      fast,
      limit: 18,
      signal: ctrl.signal,
    });
    if (ctrl.signal.aborted) return;
    smartRecommendations = data.forYou || [];
    smartPager.cursor = data.forYouCursor || null;
    smartPager.hasMore = Boolean(data.forYouHasMore && data.forYouCursor);
    smartPager.loading = false;
    smartPager.seenIds = new Set(smartRecommendations.map((t) => t.id));
    recordRecentShownTracks(smartRecommendations);

    if (Array.isArray(data.homeSections)) {
      homeSections = data.homeSections;
      homeSectionsPager.cursor = data.homeSectionsCursor || null;
      homeSectionsPager.hasMore = Boolean(data.homeSectionsHasMore && data.homeSectionsCursor);
      homeSectionsPager.loading = false;
      homeSectionsPager.seenTitles = new Set(homeSections.map((s) => String(s?.title || '').trim().toLowerCase()));
    }

    todaysHits = data.todaysHits || [];
    hitsPager.cursor = data.todaysHitsCursor || null;
    hitsPager.hasMore = Boolean(data.todaysHitsHasMore && data.todaysHitsCursor);
    hitsPager.loading = false;
    hitsPager.seenIds = new Set(todaysHits.map((t) => t.id));
    recordRecentShownTracks(todaysHits);

    topicShelves = data.topics || [];
    topicsCatalogPager.hasMore = data.topicsHasMore !== undefined ? Boolean(data.topicsHasMore) : true;
    artistsForYou = data.artistsForYou || [];
    artistsPager.cursor = data.artistsCursor || null;
    artistsPager.hasMore = Boolean(data.artistsHasMore && data.artistsCursor);
    artistsPager.loading = false;
    artistsPager.seenNames = new Set(artistsForYou.map((a) => String(a.name || '').trim().toLowerCase()));

    for (const tp of topicShelves) {
      if (tp?.id && Array.isArray(tp.tracks) && tp.tracks.length > 0) {
        topicTracksCache.set(tp.id, {
          tracks: tp.tracks,
          nextCursor: tp.nextCursor || null,
          hasMore: Boolean(tp.hasMore && tp.nextCursor),
          loading: false,
          refreshNeeded: false,
        });
      }
    }
    const mergedTopics = buildMergedTopics();
    if (!mergedTopics.some((tp) => tp.id === activeTopicId)) {
      activeTopicId = mergedTopics[0]?.id || '';
    }
    if (!skipRender) {
      renderHomeShelves({ force: true, randomizeReplay: refresh });
    }
    if (showFeedback) showToast(t('toastAllRefreshed'));
  } catch (err) {
    if (err?.name === 'AbortError') return;
    // Keep existing recommendations quietly
  } finally {
    if (recsAbortCtrl === ctrl) {
      recsAbortCtrl = null;
    }
  }
}

async function refreshAllCategories() {
  if (activeView !== 'home') {
    pushCurrentNavSnapshot();
    setView('home');
    return;
  }
  if (typeof els.mainStage.scrollTo === 'function') {
    els.mainStage.scrollTo({ top: 0, behavior: 'auto' });
  } else {
    els.mainStage.scrollTop = 0;
  }
  if (isRefreshingAll) return;

  isRefreshingAll = true;
  els.brandBtn.classList.add('is-refreshing');
  els.homeView.classList.add('is-reloading');
  els.homeReloadOverlay.classList.remove('hidden');
  favoritesHomePager.visibleCount = 10;
  replayPager.visibleCount = 10;

  try {
    await loadSmartRecommendations({ showFeedback: true, refresh: true, fast: true });
  } finally {
    isRefreshingAll = false;
    els.brandBtn.classList.remove('is-refreshing');
    els.homeView.classList.remove('is-reloading');
    els.homeReloadOverlay.classList.add('hidden');
  }
}

function buildAlbumLinkHtml(track) {
  if (!track?.album) return '';
  if (track.albumId) {
    return `<span class="album-link" role="button" tabindex="0" data-album-id="${escapeHtml(track.albumId)}" data-album-title="${escapeHtml(track.album)}" data-album-thumb="${escapeHtml(track.highResThumbnail || track.thumbnail || '')}">${escapeHtml(track.album)}</span>`;
  }
  return escapeHtml(track.album);
}

function attachAlbumLinkHandlers(container) {
  container.querySelectorAll('.album-link').forEach((el) => {
    const open = (e) => {
      e.stopPropagation();
      const id = el.dataset.albumId || '';
      const title = el.dataset.albumTitle || '';
      const thumbnail = el.dataset.albumThumb || '';
      if (id) openAlbumView({ id, title, thumbnail });
    };
    el.addEventListener('click', open);
    el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        open(e);
      }
    });
  });
}

function syncAlbumSaveButton() {
  if (!els.albumSaveBtn) return;
  if (!currentAlbumInfo?.id || activeResultsMode !== 'album') {
    els.albumSaveBtn.classList.add('hidden');
    return;
  }
  const saved = isAlbumSaved(currentAlbumInfo.id);
  els.albumSaveBtn.classList.remove('hidden');
  els.albumSaveBtn.classList.toggle('saved', saved);
  els.albumSaveBtn.textContent = saved ? t('savedAlbumBtn') : t('saveAlbumBtn');
}

function syncArtistFollowButton() {
  if (!els.artistFollowBtn) return;
  if (!currentArtistInfo || activeResultsMode !== 'artist') {
    els.artistFollowBtn.classList.add('hidden');
    return;
  }
  const followed = isArtistFollowed(currentArtistInfo.id, currentArtistInfo.name);
  els.artistFollowBtn.classList.remove('hidden');
  els.artistFollowBtn.classList.toggle('following', followed);
  els.artistFollowBtn.textContent = followed ? t('followingArtistBtn') : t('followArtistBtn');
}

function createTrackRow(track) {
  const current = getCurrentTrack();
  const isPlayingThis = current?.id === track.id;
  const liked = isLiked(track.id);

  const row = document.createElement('div');
  row.className = `track-row${isPlayingThis ? ' is-playing' : ''}`;
  row.dataset.id = track.id;

  const thumbSrc = resolveArtUrl(track.thumbnail || track.highResThumbnail);
  row.innerHTML = `
    <div class="track-thumb-wrap">
      <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy">
      <div class="track-play-overlay">${isPlayingThis && !engine.isPaused() ? '❚❚' : '▶'}</div>
    </div>
    <div class="track-meta">
      <p class="track-title">${escapeHtml(track.title)}</p>
      <p class="track-sub">${buildArtistLinksHtml(track)}${track.album ? ` • ${buildAlbumLinkHtml(track)}` : ''}</p>
    </div>
    <span class="track-duration">${escapeHtml(track.durationText || '')}</span>
    <div class="track-actions">
      <button class="icon-btn act-radio" type="button" title="${escapeHtml(t('radioTooltip'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="2"></circle><path d="M16.24 7.76a6 6 0 0 1 0 8.49"></path><path d="M7.76 16.24a6 6 0 0 1 0-8.49"></path></svg>
      </button>
      <button class="icon-btn act-play-next" type="button" title="${escapeHtml(t('playNextTooltip'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><polygon points="5 4 15 12 5 20 5 4"></polygon><line x1="19" y1="5" x2="19" y2="19"></line></svg>
      </button>
      <button class="icon-btn act-queue" type="button" title="${escapeHtml(t('addQueueTooltip'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"></line><line x1="5" y1="12" x2="19" y2="12"></line></svg>
      </button>
      <button class="icon-btn act-playlist" type="button" title="${escapeHtml(t('savePlaylistBtn'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21l-7-5-7 5V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"></path></svg>
      </button>
      <button class="icon-btn act-like${liked ? ' liked' : ''}" type="button" title="${escapeHtml(t('likeBtn'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M20.84 4.61a5.5 5.5 0 0 0-7.78 0L12 5.67l-1.06-1.06a5.5 5.5 0 0 0-7.78 7.78l1.06 1.06L12 21.23l7.78-7.78 1.06-1.06a5.5 5.5 0 0 0 0-7.78z"></path></svg>
      </button>
      <button class="icon-btn act-download" type="button" title="${escapeHtml(t('downloadMp3Btn'))}">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"></path><polyline points="7 10 12 15 17 10"></polyline><line x1="12" y1="15" x2="12" y2="3"></line></svg>
      </button>
    </div>
  `;

  bindImageFallback(row.querySelector('img'));
  attachArtistLinkHandlers(row);
  attachAlbumLinkHandlers(row);

  row.addEventListener('click', (e) => {
    if (e.target.closest('.track-actions') || e.target.closest('.artist-link') || e.target.closest('.album-link')) return;
    if (getCurrentTrack()?.id === track.id) {
      engine.togglePlay();
    } else {
      playTrack(track);
    }
  });

  row.querySelector('.act-radio').addEventListener('click', (e) => {
    e.stopPropagation();
    playTrack(track);
    showToast(t('toastRadioStarted', { title: track.title }));
  });

  row.querySelector('.act-play-next').addEventListener('click', (e) => {
    e.stopPropagation();
    insertPlayNext(track);
  });

  row.querySelector('.act-queue').addEventListener('click', (e) => {
    e.stopPropagation();
    appendToQueue(track);
  });

  row.querySelector('.act-playlist').addEventListener('click', (e) => {
    e.stopPropagation();
    openPlaylistModal(track);
  });

  row.querySelector('.act-like').addEventListener('click', (e) => {
    e.stopPropagation();
    const nowLiked = toggleLike(track);
    e.currentTarget.classList.toggle('liked', nowLiked);
    syncLikeButtons();
    renderLibrary();
    showToast(nowLiked ? t('toastAddedLike') : t('toastRemovedLike'));
  });

  row.querySelector('.act-download').addEventListener('click', (e) => {
    e.stopPropagation();
    triggerMp3Download(track, e.currentTarget);
  });

  bindHoverResolve(row, track);
  return row;
}

function updateResultsMoreUI() {
  const showMore = Boolean(resultsPager.hasMore && resultsPager.cursor);
  els.resultsMoreWrap.classList.toggle('hidden', !showMore);
  els.loadMoreResultsBtn.disabled = resultsPager.loading;
  els.loadMoreResultsBtn.classList.toggle('is-loading', resultsPager.loading);
  els.loadMoreResultsBtn.textContent = resultsPager.loading ? t('loadingMore') : t('loadMore');
}

function hideArtistBanner() {
  currentAlbumInfo = null;
  currentArtistInfo = null;
  els.albumSaveBtn.classList.add('hidden');
  els.artistFollowBtn.classList.add('hidden');
  els.artistBanner.classList.add('hidden');
  els.artistBannerAvatar.classList.remove('is-album');
  els.artistAlbumsWrap.classList.add('hidden');
  els.artistAlbumsGrid.innerHTML = '';
}

function renderResults(tracks, heading, subtitle, { append = false } = {}) {
  if (!append) {
    currentResults = [];
    resultsPager.seenIds = new Set();
    els.resultsList.innerHTML = '';
  }

  const added = [];
  for (const raw of tracks || []) {
    const clean = sanitizeTrack(raw);
    if (clean && !resultsPager.seenIds.has(clean.id)) {
      resultsPager.seenIds.add(clean.id);
      currentResults.push(clean);
      added.push(clean);
    }
  }

  els.resultsHeading.textContent = heading;
  if (subtitle) {
    els.resultsSubtitle.textContent = subtitle;
  } else if (resultsPager.mode === 'search') {
    els.resultsSubtitle.textContent = t('searchResultsSubtitle', { count: currentResults.length });
  } else if (resultsPager.mode === 'explore') {
    els.resultsSubtitle.textContent = t('exploreSubtitle', { count: currentResults.length });
  } else if (resultsPager.mode === 'artist') {
    els.resultsSubtitle.textContent = t('artistTracksCount', { count: currentResults.length });
  } else if (resultsPager.mode === 'album') {
    els.resultsSubtitle.textContent = t('albumTracksCount', { count: currentResults.length });
  }

  els.playAllResultsBtn.classList.toggle('hidden', currentResults.length === 0);
  els.downloadAllResultsBtn.classList.toggle('hidden', currentResults.length === 0);
  els.clearHistoryResultsBtn.classList.toggle('hidden', !(resultsPager.mode === 'history' && currentResults.length > 0));

  if (currentResults.length === 0) {
    const emptyMsg = resultsPager.mode === 'history'
      ? t('historyEmpty')
      : resultsPager.mode === 'favorites'
        ? t('likesEmpty')
        : t('noResults');
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(emptyMsg)}</div>`;
    updateResultsMoreUI();
    return;
  }

  added.forEach((track) => {
    els.resultsList.appendChild(createTrackRow(track));
  });
  updateResultsMoreUI();
}

async function performSearch(query, { pushHistory = true } = {}) {
  const q = query.trim();
  if (!q) return;

  if (pushHistory) pushCurrentNavSnapshot();
  hideSuggestions();
  hideArtistBanner();
  activeResultsMode = 'search';
  resultsPager.mode = 'search';
  resultsPager.query = q;
  resultsPager.type = searchFilter;
  resultsPager.cursor = null;
  resultsPager.hasMore = false;
  resultsPager.loading = false;

  setView('results');
  els.resultsHeading.textContent = t('searchResultsTitle', { query: q });
  els.resultsSubtitle.textContent = t('searchingStatus');
  els.playAllResultsBtn.classList.add('hidden');
  els.downloadAllResultsBtn.classList.add('hidden');
  els.clearHistoryResultsBtn.classList.add('hidden');
  els.resultsMoreWrap.classList.add('hidden');
  els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('loadingResults'))}</div>`;
  els.mainStage.scrollTop = 0;

  if (searchAbortCtrl) searchAbortCtrl.abort();
  searchAbortCtrl = new AbortController();

  try {
    const res = await api.searchMusic(q, searchFilter, { signal: searchAbortCtrl.signal });
    resultsPager.cursor = res.nextCursor;
    resultsPager.hasMore = res.hasMore;
    renderResults(
      res.tracks,
      t('searchResultsTitle', { query: q }),
      t('searchResultsSubtitle', { count: res.tracks.length })
    );
  } catch (err) {
    if (err.name === 'AbortError') return;
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('toastSearchError', { err: err.message }))}</div>`;
  }
}

async function loadMoreResults() {
  if (resultsPager.loading || !resultsPager.hasMore || !resultsPager.cursor) return;
  resultsPager.loading = true;
  updateResultsMoreUI();

  try {
    if (resultsPager.mode === 'search') {
      const res = await api.searchMusic(resultsPager.query, resultsPager.type, {
        cursor: resultsPager.cursor,
        signal: searchAbortCtrl?.signal,
      });
      resultsPager.cursor = res.nextCursor;
      resultsPager.hasMore = res.hasMore;
      renderResults(res.tracks, els.resultsHeading.textContent, null, { append: true });
    } else if (resultsPager.mode === 'explore') {
      const res = await api.fetchExplore({
        history: store.history,
        likes: store.likes,
        vibes: store.prefs.vibes,
        skippedIds: store.skippedIds,
        recentShownIds,
        cursor: resultsPager.cursor,
        signal: searchAbortCtrl?.signal,
      });
      resultsPager.cursor = res.nextCursor;
      resultsPager.hasMore = res.hasMore;
      recordRecentShownTracks(res.tracks);
      renderResults(res.tracks, els.resultsHeading.textContent, null, { append: true });
    } else if (resultsPager.mode === 'artist') {
      const res = await api.fetchArtist({
        id: resultsPager.artistId,
        name: resultsPager.artistName,
        cursor: resultsPager.cursor,
        signal: searchAbortCtrl?.signal,
      });
      resultsPager.cursor = res.nextCursor;
      resultsPager.hasMore = res.hasMore;
      renderResults(res.tracks || [], els.resultsHeading.textContent, null, { append: true });
    } else if (resultsPager.mode === 'remote-playlist') {
      const res = await api.fetchPlaylistPage({
        id: resultsPager.remotePlaylistId,
        cursor: resultsPager.cursor,
        signal: searchAbortCtrl?.signal,
      });
      const tracks = res.tracks || [];
      resultsPager.cursor = res.nextCursor || null;
      resultsPager.hasMore = Boolean(res.hasMore && res.nextCursor && tracks.length > 0);
      const plObj = store.playlists.find((p) => p.id === resultsPager.playlistId);
      if (plObj && tracks.length > 0) {
        const existing = new Set((plObj.tracks || []).map((t) => t.id));
        plObj.tracks = [...(plObj.tracks || []), ...tracks.filter((t) => t?.id && !existing.has(t.id))];
      }
      renderResults(
        tracks,
        els.resultsHeading.textContent,
        t('playlistViewSubtitle', { count: currentResults.length + tracks.length }),
        { append: true }
      );
    } else if (resultsPager.mode === 'history' || resultsPager.mode === 'favorites') {
      const batchSize = 30;
      const nextSlice = resultsPager.localTracks.slice(
        resultsPager.localOffset,
        resultsPager.localOffset + batchSize
      );
      resultsPager.localOffset += nextSlice.length;
      resultsPager.hasMore = resultsPager.localOffset < resultsPager.localTracks.length;
      resultsPager.cursor = resultsPager.hasMore ? 'local' : null;
      const sub = resultsPager.mode === 'history'
        ? t('historyViewSubtitle', { count: resultsPager.localTracks.length })
        : t('favoritesViewSubtitle', { count: resultsPager.localTracks.length });
      renderResults(nextSlice, els.resultsHeading.textContent, sub, { append: true });
    }
  } catch {
    resultsPager.hasMore = false;
  } finally {
    resultsPager.loading = false;
    updateResultsMoreUI();
  }
}

async function openExplore({ pushHistory = true, refresh = true } = {}) {
  if (pushHistory && !(activeView === 'results' && activeResultsMode === 'explore')) {
    pushCurrentNavSnapshot();
  }
  hideArtistBanner();
  activeResultsMode = 'explore';
  resultsPager.mode = 'explore';
  resultsPager.cursor = null;
  resultsPager.hasMore = false;
  resultsPager.loading = false;

  setView('results');
  els.resultsHeading.textContent = t('exploreHeading');
  els.resultsSubtitle.textContent = t('exploreLoading');
  els.playAllResultsBtn.classList.add('hidden');
  els.downloadAllResultsBtn.classList.add('hidden');
  els.clearHistoryResultsBtn.classList.add('hidden');
  els.resultsMoreWrap.classList.add('hidden');
  els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('exploreLoadingBody'))}</div>`;
  els.mainStage.scrollTop = 0;

  if (searchAbortCtrl) searchAbortCtrl.abort();
  searchAbortCtrl = new AbortController();

  try {
    const res = await api.fetchExplore({
      history: store.history,
      likes: store.likes,
      vibes: store.prefs.vibes,
      skippedIds: store.skippedIds,
      recentShownIds,
      refresh,
      signal: searchAbortCtrl.signal,
    });
    resultsPager.cursor = res.nextCursor;
    resultsPager.hasMore = res.hasMore;
    recordRecentShownTracks(res.tracks);
    renderResults(res.tracks, t('exploreHeading'), t('exploreSubtitle', { count: res.tracks.length }));
  } catch (err) {
    if (err.name === 'AbortError') return;
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('toastExploreError', { err: err.message }))}</div>`;
  }
}

async function openArtistView({ id = '', name = '' }, { pushHistory = true } = {}) {
  if (pushHistory) pushCurrentNavSnapshot();
  if (dockOpen) {
    dockOpen = false;
    syncDockVisibility();
  }
  hideSuggestions();
  currentAlbumInfo = null;
  els.albumSaveBtn.classList.add('hidden');
  activeResultsMode = 'artist';
  resultsPager.mode = 'artist';
  resultsPager.artistId = id;
  resultsPager.artistName = name;
  resultsPager.cursor = null;
  resultsPager.hasMore = false;
  resultsPager.loading = false;
  currentArtistInfo = { id: id || '', name: name || t('artistTag'), thumbnail: '', subscribers: '' };

  setView('results');
  els.artistBanner.classList.remove('hidden');
  els.artistBannerAvatar.classList.remove('is-album');
  els.artistBannerTag.textContent = t('artistTag');
  els.artistBannerAvatar.src = FALLBACK_ART_URL;
  els.artistBannerName.textContent = name || t('artistTag');
  els.artistBannerMeta.textContent = t('artistLoading');
  syncArtistFollowButton();
  els.artistAlbumsWrap.classList.add('hidden');
  els.resultsHeading.textContent = name || t('artistTag');
  els.resultsSubtitle.textContent = t('artistLoading');
  els.playAllResultsBtn.classList.add('hidden');
  els.downloadAllResultsBtn.classList.add('hidden');
  els.clearHistoryResultsBtn.classList.add('hidden');
  els.resultsMoreWrap.classList.add('hidden');
  els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('loadingResults'))}</div>`;
  els.mainStage.scrollTop = 0;

  if (searchAbortCtrl) searchAbortCtrl.abort();
  searchAbortCtrl = new AbortController();

  try {
    const data = await api.fetchArtist({ id, name, signal: searchAbortCtrl.signal });
    const artist = data.artist || { name: name || t('artistTag'), thumbnail: '', subscribers: '' };
    const tracks = data.tracks || [];
    const albums = data.albums || [];

    resultsPager.artistId = artist.id || id || '';
    resultsPager.artistName = artist.name || name || t('artistTag');
    currentArtistInfo = {
      id: resultsPager.artistId,
      name: resultsPager.artistName,
      thumbnail: artist.thumbnail || '',
      subscribers: artist.subscribers || '',
    };
    const updatedArtist = syncFollowedArtistMeta(currentArtistInfo);
    syncArtistFollowButton();
    if (updatedArtist) {
      patchSidebarArtistRow(updatedArtist);
    }
    syncSidebarArtistActiveState(resultsPager.artistId, resultsPager.artistName);
    updateBreadcrumb();
    els.artistBannerName.textContent = resultsPager.artistName;
    els.artistBannerAvatar.src = resolveArtUrl(artist.thumbnail);
    const metaParts = [artist.subscribers, t('artistTracksCount', { count: tracks.length })].filter(Boolean);
    els.artistBannerMeta.textContent = metaParts.join(' • ');

    if (albums.length > 0) {
      els.artistAlbumsGrid.innerHTML = '';
      albums.forEach((al) => {
        const card = document.createElement('div');
        card.className = 'album-card';
        card.setAttribute('role', 'button');
        card.setAttribute('tabindex', '0');
        const saved = al.id ? isAlbumSaved(al.id) : false;
        card.innerHTML = `
          <img src="${escapeHtml(resolveArtUrl(al.thumbnail))}" alt="" loading="lazy">
          ${al.id ? `<button class="album-save-mini${saved ? ' saved' : ''}" type="button" title="${escapeHtml(saved ? t('savedAlbumBtn') : t('saveAlbumBtn'))}">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 21l-7-5-7 5V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"></path></svg>
          </button>` : ''}
          <p class="album-card-title">${escapeHtml(al.title)}</p>
          <p class="album-card-sub">${escapeHtml(al.subtitle || '')}</p>
        `;
        bindImageFallback(card.querySelector('img'));
        const saveMini = card.querySelector('.album-save-mini');
        if (saveMini) {
          saveMini.addEventListener('click', (e) => {
            e.stopPropagation();
            const nowSaved = toggleSaveAlbum({
              id: al.id,
              title: al.title,
              artist: resultsPager.artistName,
              subtitle: al.subtitle || '',
              thumbnail: al.thumbnail || '',
            });
            saveMini.classList.toggle('saved', nowSaved);
            saveMini.title = nowSaved ? t('savedAlbumBtn') : t('saveAlbumBtn');
            renderLibrary();
            showToast(t(nowSaved ? 'toastAlbumSaved' : 'toastAlbumRemoved', { title: al.title }));
          });
        }
        const openAlbum = () => {
          if (al.id) {
            openAlbumView({ id: al.id, title: al.title, thumbnail: al.thumbnail, fallbackQuery: `${artist.name} ${al.title}`.trim() });
          } else {
            const q = `${artist.name} ${al.title}`.trim();
            els.searchInput.value = q;
            els.searchClearBtn.classList.remove('hidden');
            performSearch(q);
          }
        };
        card.addEventListener('click', (e) => {
          if (e.target.closest('.album-save-mini')) return;
          openAlbum();
        });
        card.addEventListener('keydown', (e) => {
          if ((e.key === 'Enter' || e.key === ' ') && !e.target.closest('.album-save-mini')) {
            e.preventDefault();
            openAlbum();
          }
        });
        els.artistAlbumsGrid.appendChild(card);
      });
      els.artistAlbumsWrap.classList.remove('hidden');
    }

    resultsPager.cursor = data.nextCursor || null;
    resultsPager.hasMore = Boolean(data.hasMore);
    renderResults(
      tracks,
      resultsPager.artistName,
      t('artistTracksCount', { count: tracks.length })
    );
  } catch (err) {
    if (err.name === 'AbortError') return;
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('toastArtistError', { err: err.message }))}</div>`;
  }
}

async function openAlbumView({ id = '', title = '', thumbnail = '', fallbackQuery = '' }, { pushHistory = true } = {}) {
  if (pushHistory) pushCurrentNavSnapshot();
  if (dockOpen) {
    dockOpen = false;
    syncDockVisibility();
  }
  hideSuggestions();
  currentArtistInfo = null;
  syncArtistFollowButton();
  activeResultsMode = 'album';
  resultsPager.mode = 'album';
  resultsPager.albumId = id;
  resultsPager.albumTitle = title || t('albumTag');
  resultsPager.cursor = null;
  resultsPager.hasMore = false;
  resultsPager.loading = false;
  currentAlbumInfo = id ? { id, title: resultsPager.albumTitle, artist: '', subtitle: '', thumbnail } : null;

  setView('results');
  els.artistBanner.classList.remove('hidden');
  els.artistBannerAvatar.classList.add('is-album');
  els.artistBannerTag.textContent = t('albumTag');
  els.artistBannerAvatar.src = resolveArtUrl(thumbnail);
  els.artistBannerName.textContent = resultsPager.albumTitle;
  els.artistBannerMeta.textContent = t('albumLoading');
  els.artistAlbumsWrap.classList.add('hidden');
  syncAlbumSaveButton();
  els.resultsHeading.textContent = resultsPager.albumTitle;
  els.resultsSubtitle.textContent = t('albumLoading');
  els.playAllResultsBtn.classList.add('hidden');
  els.downloadAllResultsBtn.classList.add('hidden');
  els.clearHistoryResultsBtn.classList.add('hidden');
  els.resultsMoreWrap.classList.add('hidden');
  els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('loadingResults'))}</div>`;
  els.mainStage.scrollTop = 0;

  if (searchAbortCtrl) searchAbortCtrl.abort();
  searchAbortCtrl = new AbortController();

  try {
    const data = await api.fetchAlbum({ id, signal: searchAbortCtrl.signal });
    const album = data.album || { id, title: resultsPager.albumTitle, artist: '', subtitle: '', thumbnail };
    const tracks = data.tracks || [];
    if (tracks.length === 0 && fallbackQuery) {
      performSearch(fallbackQuery, { pushHistory: false });
      return;
    }
    resultsPager.albumTitle = album.title || resultsPager.albumTitle;
    currentAlbumInfo = {
      id: album.id || id,
      title: resultsPager.albumTitle,
      artist: album.artist || '',
      subtitle: album.subtitle || '',
      thumbnail: album.thumbnail || thumbnail || '',
    };
    updateBreadcrumb();
    syncAlbumSaveButton();
    els.artistBannerName.textContent = resultsPager.albumTitle;
    els.artistBannerAvatar.src = resolveArtUrl(album.thumbnail || thumbnail);
    const meta = [album.artist, album.subtitle, t('albumTracksCount', { count: tracks.length })]
      .filter(Boolean)
      .join(' • ');
    els.artistBannerMeta.textContent = meta;

    renderResults(tracks, resultsPager.albumTitle, t('albumTracksCount', { count: tracks.length }));
  } catch (err) {
    if (err.name === 'AbortError') return;
    if (fallbackQuery) {
      performSearch(fallbackQuery, { pushHistory: false });
      return;
    }
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('toastAlbumError', { err: err.message }))}</div>`;
  }
}

function openHistoryView({ pushHistory = true } = {}) {
  if (pushHistory && !(activeView === 'results' && activeResultsMode === 'history')) {
    pushCurrentNavSnapshot();
  }
  hideSuggestions();
  hideArtistBanner();
  activeResultsMode = 'history';
  resultsPager.mode = 'history';
  resultsPager.localTracks = store.history;
  resultsPager.localOffset = Math.min(30, store.history.length);
  resultsPager.hasMore = store.history.length > 30;
  resultsPager.cursor = resultsPager.hasMore ? 'local' : null;
  resultsPager.loading = false;
  setView('results');
  els.mainStage.scrollTop = 0;
  renderResults(
    store.history.slice(0, 30),
    t('recentShelfTitle'),
    t('historyViewSubtitle', { count: store.history.length })
  );
}

function openLikesView({ pushHistory = true } = {}) {
  if (pushHistory && !(activeView === 'results' && activeResultsMode === 'favorites')) {
    pushCurrentNavSnapshot();
  }
  hideSuggestions();
  hideArtistBanner();
  activeResultsMode = 'favorites';
  resultsPager.mode = 'favorites';
  resultsPager.localTracks = store.likes;
  resultsPager.localOffset = Math.min(30, store.likes.length);
  resultsPager.hasMore = store.likes.length > 30;
  resultsPager.cursor = resultsPager.hasMore ? 'local' : null;
  resultsPager.loading = false;
  setView('results');
  els.mainStage.scrollTop = 0;
  renderResults(
    store.likes.slice(0, 30),
    t('tabLikes'),
    t('favoritesViewSubtitle', { count: store.likes.length })
  );
}

async function openPlaylistView(pl, { pushHistory = true } = {}) {
  if (!pl) return;
  if (pushHistory) pushCurrentNavSnapshot();
  hideSuggestions();
  hideArtistBanner();
  activeResultsMode = 'playlist';
  resultsPager.mode = pl.source === 'youtube' && pl.remoteId ? 'remote-playlist' : 'playlist';
  resultsPager.playlistName = pl.name;
  resultsPager.playlistId = pl.id;
  resultsPager.remotePlaylistId = pl.remoteId || '';
  resultsPager.cursor = null;
  resultsPager.hasMore = false;
  resultsPager.loading = false;
  setView('results');
  els.mainStage.scrollTop = 0;

  if (pl.source === 'youtube' && pl.remoteId && (!pl.tracks || pl.tracks.length === 0)) {
    els.resultsHeading.textContent = pl.name;
    els.resultsSubtitle.textContent = pl.subtitle || t('playlistLoading');
    els.playAllResultsBtn.classList.add('hidden');
    els.downloadAllResultsBtn.classList.add('hidden');
    els.clearHistoryResultsBtn.classList.add('hidden');
    els.resultsMoreWrap.classList.add('hidden');
    els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('playlistLoading'))}</div>`;

    if (searchAbortCtrl) searchAbortCtrl.abort();
    searchAbortCtrl = new AbortController();
    try {
      const page = await api.fetchPlaylistPage({ id: pl.remoteId, signal: searchAbortCtrl.signal });
      const tracks = page.tracks || [];
      const targetPl = store.playlists.find((p) => p.id === pl.id);
      if (targetPl) {
        targetPl.tracks = tracks;
        if (page.thumbnail && !targetPl.thumbnail) targetPl.thumbnail = page.thumbnail;
        renderLibrary();
      }
      resultsPager.cursor = page.nextCursor || null;
      resultsPager.hasMore = Boolean(page.hasMore && page.nextCursor && tracks.length > 0);
      renderResults(tracks, pl.name, t('playlistViewSubtitle', { count: tracks.length }));
    } catch (err) {
      if (err.name === 'AbortError') return;
      els.resultsList.innerHTML = `<div class="status-empty">${escapeHtml(t('toastPlaylistError', { err: err.message }))}</div>`;
    }
    return;
  }

  renderResults(
    pl.tracks || [],
    pl.name,
    t('playlistViewSubtitle', { count: (pl.tracks || []).length })
  );
}

// ============================================================================
// PLAYBACK, QUEUE & CONTINUOUS AUTOPLAY
// ============================================================================

function trimPlayedQueueIfOversized() {
  if (store.queue.length <= 70 || store.currentIndex <= 14) return;
  const dropCount = store.currentIndex - 10;
  store.queue.splice(0, dropCount);
  store.currentIndex -= dropCount;
}

function clearTrackAuxWork() {
  if (prefetchSettleTimer) {
    clearTimeout(prefetchSettleTimer);
    prefetchSettleTimer = null;
  }
  if (upnextAbortCtrl) {
    upnextAbortCtrl.abort();
    upnextAbortCtrl = null;
  }
  if (lyricsAbortCtrl) {
    lyricsAbortCtrl.abort();
    lyricsAbortCtrl = null;
  }
}

function ensureNowPlayingOpen() {
  if (!dockOpen) {
    dockOpen = true;
    syncDockVisibility();
  }
}

async function playTrack(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return;
  shufflePlayedIds = new Set([clean.id]);
  store.queue = [clean];
  store.currentIndex = 0;
  store.lastPosition = 0;
  persistState();
  ensureNowPlayingOpen();

  const mySeq = playbackSeq + 1;
  await startCurrentQueueTrack(true, 0, { skipAutoplayBuffer: true });
  if (playbackSeq === mySeq && store.prefs.autoplay) {
    await extendQueueTracks({ seedVideoId: clean.id, replaceUpcoming: true, expectedSeq: mySeq });
  }
}

async function playTrackFromList(tracks, startIdx = 0) {
  const cleanList = (tracks || []).map(sanitizeTrack).filter(Boolean);
  if (cleanList.length === 0) return;
  store.queue = cleanList;
  store.currentIndex = Math.max(0, Math.min(startIdx, store.queue.length - 1));
  const current = getCurrentTrack();
  shufflePlayedIds = current ? new Set([current.id]) : new Set();
  store.lastPosition = 0;
  persistState();
  ensureNowPlayingOpen();

  await startCurrentQueueTrack(true);
  ensureAutoplayBuffer();
}

async function startCurrentQueueTrack(
  autoplay = true,
  startPosition = 0,
  { skipAutoplayBuffer = false, forceReload = false, deferLoad = false, isAutoErrorSkip = false } = {}
) {
  const track = getCurrentTrack();
  if (!track) return;

  clearTrackAuxWork();
  if (!isAutoErrorSkip) {
    consecutiveErrors = 0;
  }
  const mySeq = ++playbackSeq;
  lastSavedPosition = -1;
  loadedStreamFormat = store.prefs.streamFormat || 'aac';
  updatePlayerMetadataUI(track);
  renderQueue();
  highlightPlayingRows();

  if (autoplay) {
    recordHistory(track);
    els.libRecentCount.textContent = String(store.history.length);
    shufflePlayedIds.add(track.id);
  }

  const streamUrl = api.buildStreamUrl(track, loadedStreamFormat, { reload: forceReload });
  await engine.load(track, streamUrl, { autoplay, startPosition, deferLoad });
  if (playbackSeq !== mySeq) return;

  if (!deferLoad && activeZenTab === 'lyrics') {
    loadLyricsForTrack(track.id);
  }
  if (!deferLoad && !skipAutoplayBuffer) {
    ensureAutoplayBuffer();
  }
}

async function restartCurrentTrack({ forceReload = false } = {}) {
  const track = getCurrentTrack();
  if (!track) return;

  const currentSec = engine._deferredUrl ? engine.pendingSeek : engine.getCurrentTime();
  const formatChanged = loadedStreamFormat !== (store.prefs.streamFormat || 'aac');
  const needsElementReload =
    forceReload ||
    formatChanged ||
    engine.hasError() ||
    !engine.isLoaded() ||
    engine.getReadyState() < 1 ||
    currentSec <= 1.5;

  store.lastPosition = 0;
  persistState();

  if (needsElementReload) {
    const hardForce = forceReload || engine.hasError();
    await startCurrentQueueTrack(true, 0, { forceReload: hardForce });
    showToast(t('toastTrackReloaded'));
    return;
  }

  engine.seekTo(0);
  await engine.play();
  showToast(t('toastTrackRestarted'));
}

async function extendQueueTracks({
  seedVideoId = '',
  replaceUpcoming = false,
  expectedSeq = playbackSeq,
  limit = 20,
} = {}) {
  if (activeExtendPromise && !replaceUpcoming && activeExtendSeq === expectedSeq) {
    return activeExtendPromise;
  }

  const job = (async () => {
    try {
      const current = getCurrentTrack();
      const candidateSeeds = [];
      if (seedVideoId) candidateSeeds.push(seedVideoId);
      const lastTrack = store.queue[store.queue.length - 1];
      if (lastTrack?.id && !candidateSeeds.includes(lastTrack.id)) candidateSeeds.push(lastTrack.id);
      if (current?.id && !candidateSeeds.includes(current.id)) candidateSeeds.push(current.id);
      for (let i = store.queue.length - 2; i >= 0 && candidateSeeds.length < 4; i -= 1) {
        const tid = store.queue[i]?.id;
        if (tid && !candidateSeeds.includes(tid)) candidateSeeds.push(tid);
      }

      if (candidateSeeds.length === 0) return 0;

      const queueIds = new Set(store.queue.map((t) => t.id));
      const historyIds = store.history.slice(0, 15).map((t) => t.id);
      const excludeStrict = Array.from(new Set([...queueIds, ...historyIds]));
      const excludeQueueOnly = Array.from(queueIds);

      if (upnextAbortCtrl) {
        upnextAbortCtrl.abort();
      }
      const ctrl = new AbortController();
      upnextAbortCtrl = ctrl;

      try {
        let freshTracks = [];
        for (const seed of candidateSeeds) {
          if (playbackSeq !== expectedSeq || ctrl.signal.aborted) return 0;
          const fetched = await api
            .fetchUpNext(seed, excludeStrict, store.skippedIds, limit, { signal: ctrl.signal })
            .catch(() => []);
          freshTracks = fetched.filter((x) => !queueIds.has(x.id));
          if (freshTracks.length > 0) break;
        }

        if (freshTracks.length === 0) {
          for (const seed of candidateSeeds.slice(0, 2)) {
            if (playbackSeq !== expectedSeq || ctrl.signal.aborted) return 0;
            const fetched = await api
              .fetchUpNext(seed, excludeQueueOnly, store.skippedIds, limit, { signal: ctrl.signal })
              .catch(() => []);
            freshTracks = fetched.filter((x) => !queueIds.has(x.id));
            if (freshTracks.length > 0) break;
          }
        }

        if (freshTracks.length === 0) {
          if (smartRecommendations.length > 0) {
            freshTracks = smartRecommendations.filter((x) => !queueIds.has(x.id)).slice(0, limit);
          }
          if (freshTracks.length === 0 && !ctrl.signal.aborted) {
            const exploreRes = await api.fetchExplore({
              history: store.history,
              likes: store.likes,
              vibes: store.prefs.vibes,
              skippedIds: store.skippedIds,
            }).catch(() => ({ tracks: [] }));
            freshTracks = (exploreRes.tracks || []).filter((x) => !queueIds.has(x.id)).slice(0, limit);
          }
        }

        if (playbackSeq !== expectedSeq || ctrl.signal.aborted || freshTracks.length === 0) return 0;

        trimPlayedQueueIfOversized();
        const activeTrack = getCurrentTrack();
        if (replaceUpcoming && activeTrack) {
          store.queue = [activeTrack, ...freshTracks.map(sanitizeTrack).filter(Boolean)];
          store.currentIndex = 0;
          prefetchedPlaybackSeq = 0;
        } else {
          const seen = new Set(store.queue.map((t) => t.id));
          for (const item of freshTracks) {
            const clean = sanitizeTrack(item);
            if (clean && !seen.has(clean.id)) {
              seen.add(clean.id);
              store.queue.push(clean);
            }
          }
        }

        persistState();
        renderQueue();
        maybePrefetchUpcoming();
        return freshTracks.length;
      } finally {
        if (upnextAbortCtrl === ctrl) {
          upnextAbortCtrl = null;
        }
      }
    } finally {
      if (activeExtendPromise === job) {
        activeExtendPromise = null;
        activeExtendSeq = 0;
      }
    }
  })();

  if (!replaceUpcoming) {
    activeExtendPromise = job;
    activeExtendSeq = expectedSeq;
  }
  return job;
}

async function ensureAutoplayBuffer() {
  if (!store.prefs.autoplay) return;
  const remaining = store.queue.length - 1 - store.currentIndex;
  if (remaining > 2) return;
  await extendQueueTracks({ expectedSeq: playbackSeq });
}

async function loadMoreQueue(manual = false) {
  if (isLoadingMoreQueue) return;
  if (store.queue.length === 0) return;

  isLoadingMoreQueue = true;
  els.loadMoreQueueBtn.disabled = true;
  els.loadMoreQueueBtn.classList.add('is-loading');
  els.loadMoreQueueBtn.textContent = t('loadingMore');

  try {
    const added = await extendQueueTracks({ expectedSeq: playbackSeq, limit: 20 });
    if (manual) {
      showToast(added > 0 ? t('toastQueueLoadedMore', { count: added }) : t('toastNoMoreQueue'));
    }
  } finally {
    isLoadingMoreQueue = false;
    els.loadMoreQueueBtn.disabled = false;
    els.loadMoreQueueBtn.classList.remove('is-loading');
    els.loadMoreQueueBtn.textContent = t('loadMore');
  }
}

function prefetchUpcoming() {
  if (store.currentIndex < 0) return;
  const current = getCurrentTrack();
  const upcoming = store.queue.slice(store.currentIndex + 1, store.currentIndex + 2);
  const lookaheadResolve = store.queue.slice(store.currentIndex + 2, store.currentIndex + 3);
  const fullTargets = [];
  if (
    current &&
    !engine._mseActive &&
    !engine._pcmActive &&
    store.prefs.streamFormat === 'opus' &&
    (!current.durationSeconds || current.durationSeconds <= 1500)
  ) {
    fullTargets.push(current);
  }
  for (const t of upcoming) {
    if (t && t.id !== current?.id && (!t.durationSeconds || t.durationSeconds <= 1500)) {
      fullTargets.push(t);
    }
  }
  if (fullTargets.length > 0 || lookaheadResolve.length > 0) {
    api.prefetchTracks(fullTargets, store.prefs.streamFormat, lookaheadResolve);
  }
}

function maybePrefetchUpcoming() {
  if (engine.isPaused() || engine.getReadyState() < 2) return;
  if (prefetchedPlaybackSeq === playbackSeq || prefetchSettleTimer) return;
  const targetSeq = playbackSeq;
  prefetchSettleTimer = setTimeout(() => {
    prefetchSettleTimer = null;
    if (playbackSeq !== targetSeq || engine.isPaused() || engine.getReadyState() < 2) return;
    prefetchedPlaybackSeq = targetSeq;
    prefetchUpcoming();
  }, 2000);
}

async function playNext(isAuto = false, { isErrorSkip = false } = {}) {
  if (store.queue.length === 0) return;

  const mySeq = playbackSeq;
  if (!isAuto) {
    const current = getCurrentTrack();
    const played = engine.getCurrentTime();
    if (current && played > 1 && played < 20) {
      recordSkip(current.id);
    }
  }

  if (store.shuffle && store.queue.length > 1) {
    let unplayedIndices = [];
    for (let i = 0; i < store.queue.length; i += 1) {
      if (i !== store.currentIndex && !shufflePlayedIds.has(store.queue[i].id)) {
        unplayedIndices.push(i);
      }
    }
    if (unplayedIndices.length === 0 && store.prefs.autoplay) {
      await extendQueueTracks({ expectedSeq: mySeq });
      if (playbackSeq !== mySeq) return;
      for (let i = 0; i < store.queue.length; i += 1) {
        if (i !== store.currentIndex && !shufflePlayedIds.has(store.queue[i].id)) {
          unplayedIndices.push(i);
        }
      }
    }
    if (unplayedIndices.length === 0) {
      shufflePlayedIds.clear();
      unplayedIndices = store.queue.map((_, i) => i).filter((i) => i !== store.currentIndex);
    }
    const nextIdx = unplayedIndices[Math.floor(Math.random() * unplayedIndices.length)] ?? 0;
    store.currentIndex = nextIdx;
    store.lastPosition = 0;
    persistState();
    await startCurrentQueueTrack(true, 0, { isAutoErrorSkip: isErrorSkip });
    return;
  }

  if (store.currentIndex + 1 < store.queue.length) {
    store.currentIndex += 1;
    store.lastPosition = 0;
    persistState();
    await startCurrentQueueTrack(true, 0, { isAutoErrorSkip: isErrorSkip });
    return;
  }

  if (store.repeat === 'all') {
    store.currentIndex = 0;
    store.lastPosition = 0;
    persistState();
    await startCurrentQueueTrack(true, 0, { isAutoErrorSkip: isErrorSkip });
    return;
  }

  if (store.prefs.autoplay) {
    const added = await extendQueueTracks({ expectedSeq: mySeq });
    if (playbackSeq !== mySeq) return;
    if (added > 0 && store.currentIndex + 1 < store.queue.length) {
      store.currentIndex += 1;
      store.lastPosition = 0;
      persistState();
      await startCurrentQueueTrack(true, 0, { isAutoErrorSkip: isErrorSkip });
      return;
    }
  }

  if (isAuto) {
    updatePlayStateIcons(false, true);
  }
}

async function playPrev() {
  if (store.queue.length === 0) return;
  if (engine.getCurrentTime() > 3) {
    engine.seekTo(0);
    return;
  }
  if (store.currentIndex > 0) {
    store.currentIndex -= 1;
    store.lastPosition = 0;
    persistState();
    await startCurrentQueueTrack(true);
  } else if (store.repeat === 'all') {
    store.currentIndex = store.queue.length - 1;
    store.lastPosition = 0;
    persistState();
    await startCurrentQueueTrack(true);
  } else {
    engine.seekTo(0);
  }
}

function insertPlayNext(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return;
  if (store.queue.length === 0 || store.currentIndex < 0) {
    playTrack(clean);
    return;
  }
  const existingIdx = store.queue.findIndex((t, i) => i > store.currentIndex && t.id === clean.id);
  if (existingIdx >= 0) {
    store.queue.splice(existingIdx, 1);
  }
  store.queue.splice(store.currentIndex + 1, 0, clean);
  persistState();
  renderQueue();
  maybePrefetchUpcoming();
  showToast(t('toastPlayNext', { title: clean.title }));
}

function appendToQueue(track) {
  const clean = sanitizeTrack(track);
  if (!clean) return;
  if (store.queue.length === 0 || store.currentIndex < 0) {
    playTrack(clean);
    return;
  }
  if (!store.queue.some((t) => t.id === clean.id)) {
    store.queue.push(clean);
    persistState();
    renderQueue();
    maybePrefetchUpcoming();
  }
  showToast(t('toastAddedQueue', { title: clean.title }));
}

function renderQueue({ force = false } = {}) {
  const count = store.queue.length;
  els.queueSummary.textContent = t('upNextTitle');
  els.loadMoreQueueBtn.classList.toggle('hidden', count === 0);

  if (count === 0) {
    lastQueueSignature = '';
    els.queueList.innerHTML = `<div class="status-empty">${escapeHtml(t('queueEmpty'))}</div>`;
    return;
  }

  const sig = store.queue.map((t) => t.id).join(',');
  if (!force && sig === lastQueueSignature && els.queueList.children.length === count) {
    Array.from(els.queueList.children).forEach((el, idx) => {
      el.classList.toggle('active', idx === store.currentIndex);
    });
    return;
  }
  lastQueueSignature = sig;
  els.queueList.innerHTML = '';

  store.queue.forEach((track, idx) => {
    const isActive = idx === store.currentIndex;
    const item = document.createElement('div');
    item.className = `queue-item${isActive ? ' active' : ''}`;
    const thumbSrc = resolveArtUrl(track.thumbnail || track.highResThumbnail);
    item.innerHTML = `
      <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy">
      <div class="queue-item-info">
        <p class="queue-item-title">${escapeHtml(track.title)}</p>
        <p class="queue-item-sub">${buildArtistLinksHtml(track)}${track.durationText ? ` • ${escapeHtml(track.durationText)}` : ''}</p>
      </div>
      <div class="queue-item-actions">
        <button class="icon-mini q-up" type="button" title="${escapeHtml(t('trackMoveUp'))}">↑</button>
        <button class="icon-mini q-down" type="button" title="${escapeHtml(t('trackMoveDown'))}">↓</button>
        <button class="icon-mini q-remove" type="button" title="${escapeHtml(t('trackRemove'))}">&times;</button>
      </div>
    `;

    bindImageFallback(item.querySelector('img'));
    attachArtistLinkHandlers(item);

    item.addEventListener('click', (e) => {
      if (e.target.closest('.queue-item-actions') || e.target.closest('.artist-link')) return;
      store.currentIndex = idx;
      store.lastPosition = 0;
      persistState();
      startCurrentQueueTrack(true);
    });

    item.querySelector('.q-up').addEventListener('click', (e) => {
      e.stopPropagation();
      if (idx <= 0) return;
      const [moved] = store.queue.splice(idx, 1);
      store.queue.splice(idx - 1, 0, moved);
      if (store.currentIndex === idx) store.currentIndex -= 1;
      else if (store.currentIndex === idx - 1) store.currentIndex += 1;
      persistState();
      renderQueue();
    });

    item.querySelector('.q-down').addEventListener('click', (e) => {
      e.stopPropagation();
      if (idx >= store.queue.length - 1) return;
      const [moved] = store.queue.splice(idx, 1);
      store.queue.splice(idx + 1, 0, moved);
      if (store.currentIndex === idx) store.currentIndex += 1;
      else if (store.currentIndex === idx + 1) store.currentIndex -= 1;
      persistState();
      renderQueue();
    });

    item.querySelector('.q-remove').addEventListener('click', (e) => {
      e.stopPropagation();
      const wasPlaying = !engine.isPaused();
      store.queue.splice(idx, 1);
      if (store.queue.length === 0) {
        store.currentIndex = -1;
        engine.stop();
        updatePlayerMetadataUI(null);
      } else if (idx < store.currentIndex) {
        store.currentIndex -= 1;
      } else if (idx === store.currentIndex) {
        store.currentIndex = Math.min(store.currentIndex, store.queue.length - 1);
        startCurrentQueueTrack(wasPlaying);
      }
      persistState();
      renderQueue();
    });

    els.queueList.appendChild(item);
  });
}

// ============================================================================
// PLAYER UI, SEEK BAR, AUDIO QUALITY & MP3 DOWNLOAD
// ============================================================================

function updatePlayerMetadataUI(track) {
  if (!track) {
    els.appShell.classList.remove('has-player');
    els.playerBar.classList.add('hidden');
    els.playerTitle.textContent = '—';
    els.playerArtist.textContent = '—';
    els.zenArt.src = FALLBACK_ART_URL;
    els.zenTitle.textContent = t('nowPlayingEmptyTitle');
    els.zenArtist.textContent = t('nowPlayingEmptyArtist');
    document.title = t('pageTitleIdle');
    syncLikeButtons();
    updateDynamicBackground('');
    return;
  }

  els.appShell.classList.add('has-player');
  els.playerBar.classList.remove('hidden');

  const art = track.highResThumbnail || track.thumbnail;
  els.playerArt.src = resolveArtUrl(track.thumbnail || art);
  els.playerTitle.textContent = track.title;
  els.playerArtist.innerHTML = buildArtistLinksHtml(track);
  attachArtistLinkHandlers(els.playerArtist);

  els.zenArt.src = resolveArtUrl(art);
  els.zenTitle.textContent = track.title;
  els.zenArtist.innerHTML = buildArtistLinksHtml(track);
  attachArtistLinkHandlers(els.zenArtist);

  document.title = `${track.title} — ${track.artist} | MyMuse`;
  syncLikeButtons();
  updateDynamicBackground(art);
}

function syncLikeButtons() {
  const track = getCurrentTrack();
  const liked = track ? isLiked(track.id) : false;
  els.playerLikeBtn.classList.toggle('liked', liked);
  els.zenLikeBtn.classList.toggle('liked', liked);
  els.zenLikeBtn.title = liked ? t('likedBtn') : t('likeBtn');
  refreshActiveTooltip(els.zenLikeBtn);
}

function updatePlayStateIcons(isLoading, isPaused) {
  els.playSpinner.classList.toggle('hidden', !isLoading);
  els.playIconPlay.classList.toggle('hidden', isLoading || !isPaused);
  els.playIconPause.classList.toggle('hidden', isLoading || isPaused);
}

function highlightPlayingRows() {
  const current = getCurrentTrack();
  document.querySelectorAll('.track-row, .mini-card, .compact-row').forEach((row) => {
    const active = current && row.dataset.id === current.id;
    row.classList.toggle('is-playing', Boolean(active));
    const overlay = row.querySelector('.track-play-overlay');
    if (overlay) {
      overlay.textContent = active && !engine.isPaused() ? '❚❚' : '▶';
    }
  });
}

async function refreshEngineStatsUI() {
  if (!api.isTauriDesktop()) {
    els.engineStatusText.textContent = t('engineStatusClean', { status: t('engineReady') });
    return;
  }
  els.engineStatusText.textContent = t('engineLoading');
  try {
    const diag = await api.getRuntimeDiagnostics();
    const stateLabel = diag.ytdlpReady
      ? (diag.ytdlpVersion ? t('engineVersionLabel', { version: diag.ytdlpVersion }) : t('engineReady'))
      : t('engineLoading');
    els.engineStatusText.textContent = t('engineStatusClean', { status: stateLabel });
    els.engineSubText.textContent = t('engineDesc');
  } catch {
    els.engineStatusText.textContent = t('engineStatusClean', { status: t('engineReady') });
  }
}

async function refreshCacheStatsUI() {
  els.cacheUsageText.textContent = t('cacheLoading');
  try {
    const stats = await api.fetchPipelineStats();
    const audio = stats.audioDiskCache || { files: 0, totalBytes: 0 };
    const mp3 = stats.mp3DiskCache || { files: 0, totalBytes: 0 };
    els.cacheUsageText.textContent = t('cacheUsageText', {
      audioSize: formatBytes(audio.totalBytes),
      audioFiles: audio.files,
      mp3Size: formatBytes(mp3.totalBytes),
      mp3Files: mp3.files,
    });
  } catch {
    els.cacheUsageText.textContent = '—';
  }
}

async function downloadSingleMp3(track, quiet = false) {
  const bitrate = store.prefs.mp3Bitrate || 320;
  if (api.isTauriDesktop()) {
    await api.saveMp3Native(track, bitrate);
    if (!quiet) showToast(t('toastMp3Success', { bitrate, title: track.title }));
    return;
  }

  const url = api.buildMp3DownloadUrl(track, bitrate);
  const res = await fetch(url);
  if (!res.ok) {
    const errData = await res.json().catch(() => ({}));
    throw new Error(errData.error || `HTTP ${res.status}`);
  }
  const blob = await res.blob();
  const safeArtist = track.artist && !track.title.toLowerCase().includes(track.artist.toLowerCase())
    ? `${track.artist} - `
    : '';
  const filename = `${safeArtist}${track.title}.mp3`.replace(/[<>:"/\\|?*]/g, '');

  const objUrl = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = objUrl;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(objUrl), 5000);
  if (!quiet) showToast(t('toastMp3Success', { bitrate, title: track.title }));
}

async function triggerMp3Download(track, triggerBtn = null) {
  if (!track?.id) return;
  const bitrate = store.prefs.mp3Bitrate || 320;
  if (triggerBtn) triggerBtn.disabled = true;
  showToast(t('toastPreparingMp3', { bitrate, title: track.title }));

  try {
    await downloadSingleMp3(track, false);
  } catch (err) {
    showToast(t('toastMp3Error', { err: err.message }));
  } finally {
    if (triggerBtn) triggerBtn.disabled = false;
  }
}

async function toggleBatchDownloadResults() {
  if (batchDownloadRunning) {
    batchDownloadCancel = true;
    showToast(t('toastBatchStop'));
    return;
  }
  if (!currentResults.length) return;

  const snapshot = [...currentResults];
  batchDownloadRunning = true;
  batchDownloadCancel = false;
  let success = 0;

  for (let i = 0; i < snapshot.length; i += 1) {
    if (batchDownloadCancel) break;
    const track = snapshot[i];
    els.downloadAllResultsBtn.textContent = t('toastBatchProgress', { done: i + 1, total: snapshot.length });
    try {
      await downloadSingleMp3(track, true);
      success += 1;
    } catch {
      // Skip failing track cleanly
    }
  }

  batchDownloadRunning = false;
  els.downloadAllResultsBtn.textContent = t('downloadAllMp3');
  showToast(
    batchDownloadCancel
      ? t('toastBatchStopped', { done: success, total: snapshot.length })
      : t('toastBatchDone', { done: success, total: snapshot.length })
  );
}

async function loadLyricsForTrack(videoId) {
  if (lyricsAbortCtrl) {
    lyricsAbortCtrl.abort();
  }
  const ctrl = new AbortController();
  lyricsAbortCtrl = ctrl;
  els.lyricsSource.textContent = '';
  els.lyricsBody.classList.add('is-loading');
  els.lyricsBody.textContent = t('lyricsLoading');
  try {
    const data = await api.fetchLyrics(videoId, { signal: ctrl.signal });
    if (ctrl.signal.aborted || getCurrentTrack()?.id !== videoId) return;
    els.lyricsBody.classList.remove('is-loading');
    if (data?.lyrics) {
      els.lyricsBody.textContent = data.lyrics;
      els.lyricsSource.textContent = data.source || '';
    } else {
      els.lyricsBody.textContent = t('lyricsUnavailable');
    }
  } catch (err) {
    if (err?.name === 'AbortError' || ctrl.signal.aborted || getCurrentTrack()?.id !== videoId) return;
    els.lyricsBody.classList.remove('is-loading');
    els.lyricsBody.textContent = t('lyricsError');
  } finally {
    if (lyricsAbortCtrl === ctrl) {
      lyricsAbortCtrl = null;
    }
  }
}

// ============================================================================
// PERSONAL LIBRARY SIDEBAR RENDERING
// ============================================================================

let libraryLazyObserver = null;
let artistsLazyObserver = null;
let isAppendingSidebarArtists = false;

function ensureLibraryLazyObserver() {
  if (libraryLazyObserver || typeof IntersectionObserver === 'undefined') return libraryLazyObserver;
  const scrollRoot = els.librarySidebar?.querySelector('.library-sidebar-body') || els.librarySidebar;
  libraryLazyObserver = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const key = entry.target.dataset.limitKey;
        if (!key) continue;
        libraryLazyObserver.unobserve(entry.target);
        libraryVisibleLimit[key] = (libraryVisibleLimit[key] || 18) + 18;
        renderLibrary();
      }
    },
    { root: scrollRoot, rootMargin: '120px' }
  );
  return libraryLazyObserver;
}

function getFollowedArtistsSignature(artists = store.followedArtists) {
  return (artists || [])
    .map((ar) => `${String(ar?.id || '').trim()}:${String(ar?.name || '').trim().toLowerCase()}`)
    .join('|');
}

function buildSidebarArtistKey(ar) {
  const id = String(ar?.id || '').trim();
  const nameKey = String(ar?.name || '').trim().toLowerCase();
  return id || `n:${nameKey}`;
}

function buildSidebarArtistRow(ar) {
  const item = document.createElement('div');
  item.className = 'lib-entry is-artist';
  item.dataset.artistKey = buildSidebarArtistKey(ar);
  item.dataset.artistName = String(ar?.name || '').trim().toLowerCase();
  const thumbSrc = resolveArtUrl(ar.thumbnail);
  item.innerHTML = `
    <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy" decoding="async">
    <div class="lib-entry-info">
      <p class="lib-entry-title">${escapeHtml(ar.name)}</p>
      <p class="lib-entry-sub">${escapeHtml(ar.subscribers || t('artistTag'))}</p>
    </div>
    <div class="lib-entry-actions">
      <button class="icon-mini ar-del" type="button" title="${escapeHtml(t('unfollowArtistTitle'))}">&times;</button>
    </div>
  `;
  bindImageFallback(item.querySelector('img'));
  item.querySelector('.ar-del').addEventListener('click', (e) => {
    e.stopPropagation();
    toggleFollowArtist(ar);
    syncArtistFollowButton();
    syncArtistFollowButtons();
    renderArtistsLibrary();
    showToast(t('toastArtistUnfollowed', { name: ar.name }));
  });
  item.addEventListener('click', () => {
    openArtistView({ id: ar.id || '', name: ar.name });
  });
  return item;
}

function patchSidebarArtistRow(artist) {
  if (!artist || !els.libArtistsList) return;
  const targetId = String(artist.id || '').trim();
  const targetName = String(artist.name || '').trim().toLowerCase();
  for (const row of els.libArtistsList.children) {
    if (!row.classList?.contains('lib-entry')) continue;
    const matched =
      (targetId && row.dataset.artistKey === targetId) ||
      (targetName && row.dataset.artistName === targetName);
    if (!matched) continue;
    if (targetId) row.dataset.artistKey = targetId;
    const img = row.querySelector('img');
    if (img && artist.thumbnail) {
      const nextSrc = resolveArtUrl(artist.thumbnail);
      if (img.getAttribute('src') !== nextSrc) {
        img.src = nextSrc;
      }
    }
    const subEl = row.querySelector('.lib-entry-sub');
    if (subEl && artist.subscribers) {
      subEl.textContent = artist.subscribers;
    }
    els.libArtistsList.dataset.sig = getFollowedArtistsSignature(store.followedArtists);
    break;
  }
}

function syncSidebarArtistActiveState(artistId = '', artistName = '') {
  if (!els.libArtistsList) return;
  const cleanId = String(artistId || '').trim();
  const cleanName = String(artistName || '').trim().toLowerCase();
  for (const row of els.libArtistsList.children) {
    if (!row.classList?.contains('lib-entry')) continue;
    const isMatch =
      activeView === 'results' &&
      activeResultsMode === 'artist' &&
      ((cleanId && row.dataset.artistKey === cleanId) || (cleanName && row.dataset.artistName === cleanName));
    row.classList.toggle('is-active', Boolean(isMatch));
  }
}

function ensureArtistsLazyObserver() {
  if (artistsLazyObserver || typeof IntersectionObserver === 'undefined' || !els.libArtistsList) {
    return artistsLazyObserver;
  }
  artistsLazyObserver = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        loadMoreSidebarArtists();
      }
    },
    { root: els.libArtistsList, rootMargin: '80px' }
  );
  return artistsLazyObserver;
}

function appendSidebarArtistsBatch(startIdx, count) {
  const listEl = els.libArtistsList;
  const oldSentinel = listEl.querySelector('.lib-lazy-sentinel');
  if (oldSentinel) {
    artistsLazyObserver?.unobserve(oldSentinel);
    oldSentinel.remove();
  }
  const items = store.followedArtists || [];
  const slice = items.slice(startIdx, startIdx + count);
  for (const ar of slice) {
    listEl.appendChild(buildSidebarArtistRow(ar));
  }
  const renderedCount = startIdx + slice.length;
  listEl.dataset.renderedCount = String(renderedCount);
  if (renderedCount < items.length) {
    const sentinel = document.createElement('div');
    sentinel.className = 'lib-lazy-sentinel';
    sentinel.setAttribute('aria-hidden', 'true');
    listEl.appendChild(sentinel);
    ensureArtistsLazyObserver()?.observe(sentinel);
  }
}

function loadMoreSidebarArtists() {
  if (!libArtistsExpanded || isAppendingSidebarArtists) return;
  const listEl = els.libArtistsList;
  const renderedCount = Number(listEl.dataset.renderedCount || 0);
  if (renderedCount >= store.followedArtists.length) return;
  isAppendingSidebarArtists = true;
  try {
    libraryVisibleLimit.artists = renderedCount + 15;
    appendSidebarArtistsBatch(renderedCount, 15);
    syncSidebarArtistActiveState(resultsPager.artistId, resultsPager.artistName);
  } finally {
    isAppendingSidebarArtists = false;
  }
}

function renderArtistsLibrary({ force = false } = {}) {
  const listEl = els.libArtistsList;
  els.libArtistsCount.textContent = String(store.followedArtists.length);
  if (els.libArtistsToggleBtn) {
    els.libArtistsToggleBtn.setAttribute('aria-expanded', libArtistsExpanded ? 'true' : 'false');
    els.libArtistsToggleBtn.title = t(libArtistsExpanded ? 'toggleArtistsCollapse' : 'toggleArtistsExpand');
  }
  listEl.classList.toggle('hidden', !libArtistsExpanded);

  const sig = getFollowedArtistsSignature(store.followedArtists);
  if (!libArtistsExpanded) {
    if (force || listEl.dataset.sig !== sig) {
      listEl.innerHTML = '';
      listEl.dataset.sig = '';
      listEl.dataset.loaded = '';
      listEl.dataset.renderedCount = '0';
    }
    return;
  }

  // Only re-render sidebar artists when the followed artists list itself changed (or forced e.g. locale switch)
  if (!force && listEl.dataset.loaded === '1' && listEl.dataset.sig === sig) {
    syncSidebarArtistActiveState(resultsPager.artistId, resultsPager.artistName);
    return;
  }

  listEl.innerHTML = '';
  listEl.dataset.sig = sig;
  listEl.dataset.loaded = '1';
  listEl.dataset.renderedCount = '0';

  if (store.followedArtists.length === 0) {
    listEl.innerHTML = `<p class="lib-empty-hint">${escapeHtml(t('followedArtistsEmpty'))}</p>`;
    return;
  }

  const initialCount = Math.min(store.followedArtists.length, Math.max(15, libraryVisibleLimit.artists || 15));
  libraryVisibleLimit.artists = initialCount;
  appendSidebarArtistsBatch(0, initialCount);
  syncSidebarArtistActiveState(resultsPager.artistId, resultsPager.artistName);
}

function renderLibraryChunked({ listEl, items, limitKey, emptyText, renderRow, force = false }) {
  const limit = libraryVisibleLimit[limitKey] || 18;
  const sig = `${limit}:${(items || []).map((x) => `${x?.id || ''}:${x?.name || x?.title || ''}:${x?.tracks?.length || 0}`).join('|')}`;
  if (!force && listEl.dataset.loaded === '1' && listEl.dataset.sig === sig) {
    return;
  }
  listEl.dataset.sig = sig;
  listEl.dataset.loaded = '1';
  listEl.innerHTML = '';
  if (!items || items.length === 0) {
    listEl.innerHTML = `<p class="lib-empty-hint">${escapeHtml(emptyText)}</p>`;
    return;
  }
  const slice = items.slice(0, limit);
  slice.forEach((entry) => {
    listEl.appendChild(renderRow(entry));
  });
  const remaining = items.length - slice.length;
  if (remaining > 0) {
    const moreBtn = document.createElement('button');
    moreBtn.type = 'button';
    moreBtn.className = 'lib-more-btn';
    moreBtn.textContent = t('showMoreCount', { count: remaining });
    moreBtn.addEventListener('click', () => {
      libraryVisibleLimit[limitKey] = limit + 18;
      renderLibrary();
    });
    listEl.appendChild(moreBtn);

    const sentinel = document.createElement('div');
    sentinel.className = 'lib-lazy-sentinel';
    sentinel.dataset.limitKey = limitKey;
    sentinel.setAttribute('aria-hidden', 'true');
    listEl.appendChild(sentinel);
    ensureLibraryLazyObserver()?.observe(sentinel);
  }
}

function renderLibrary({ force = false } = {}) {
  els.libRecentCount.textContent = String(store.history.length);
  els.libLikesCount.textContent = String(store.likes.length);
  els.libAlbumsCount.textContent = String(store.savedAlbums.length);

  syncLibraryActiveNav();
  renderArtistsLibrary({ force });

  renderLibraryChunked({
    listEl: els.libAlbumsList,
    items: store.savedAlbums,
    limitKey: 'albums',
    emptyText: t('savedAlbumsEmpty'),
    force,
    renderRow: (al) => {
      const item = document.createElement('div');
      item.className = 'lib-entry';
      const thumbSrc = resolveArtUrl(al.thumbnail);
      item.innerHTML = `
        <img src="${escapeHtml(thumbSrc)}" alt="" loading="lazy">
        <div class="lib-entry-info">
          <p class="lib-entry-title">${escapeHtml(al.title)}</p>
          <p class="lib-entry-sub">${escapeHtml(al.artist || al.subtitle || t('albumTag'))}</p>
        </div>
        <div class="lib-entry-actions">
          <button class="icon-mini alb-del" type="button" title="${escapeHtml(t('removeAlbumTitle'))}">&times;</button>
        </div>
      `;
      bindImageFallback(item.querySelector('img'));
      item.querySelector('.alb-del').addEventListener('click', (e) => {
        e.stopPropagation();
        toggleSaveAlbum(al);
        syncAlbumSaveButton();
        renderLibrary();
        showToast(t('toastAlbumRemoved', { title: al.title }));
      });
      item.addEventListener('click', () => {
        openAlbumView({ id: al.id, title: al.title, thumbnail: al.thumbnail });
      });
      return item;
    },
  });

  renderLibraryChunked({
    listEl: els.libPlaylistsList,
    items: store.playlists,
    limitKey: 'playlists',
    emptyText: t('playlistsEmpty'),
    force,
    renderRow: (pl) => {
      const item = document.createElement('div');
      item.className = 'lib-entry';
      const cover = pl.thumbnail || pl.tracks?.[0]?.thumbnail || pl.tracks?.[0]?.highResThumbnail || '';
      const artHtml = cover
        ? `<img src="${escapeHtml(resolveArtUrl(cover))}" alt="" loading="lazy">`
        : `<span class="lib-playlist-icon" aria-hidden="true">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">
              <line x1="8" y1="6" x2="21" y2="6"></line>
              <line x1="8" y1="12" x2="21" y2="12"></line>
              <line x1="8" y1="18" x2="15" y2="18"></line>
              <line x1="3" y1="6" x2="3.01" y2="6"></line>
              <line x1="3" y1="12" x2="3.01" y2="12"></line>
              <line x1="3" y1="18" x2="3.01" y2="18"></line>
            </svg>
          </span>`;
      const isRemote = pl.source === 'youtube' && Boolean(pl.remoteId);
      const subText = (pl.tracks?.length || 0) > 0
        ? t('playlistTracksCount', { count: pl.tracks.length })
        : (pl.subtitle || t('playlistRemoteBadge'));
      const badgeHtml = isRemote ? `<span class="lib-entry-badge">${escapeHtml(t('playlistRemoteBadge'))}</span>` : '';

      item.innerHTML = `
        ${artHtml}
        <div class="lib-entry-info">
          <p class="lib-entry-title">${escapeHtml(pl.name)}${badgeHtml}</p>
          <p class="lib-entry-sub">${escapeHtml(subText)}</p>
        </div>
        <div class="lib-entry-actions">
          <button class="icon-mini pl-play" type="button" title="${escapeHtml(t('playlistPlay'))}">▶</button>
          <button class="icon-mini pl-del" type="button" title="${escapeHtml(t('playlistDelete'))}">&times;</button>
        </div>
      `;
      const imgEl = item.querySelector('img');
      if (imgEl) bindImageFallback(imgEl);
      item.querySelector('.pl-play').addEventListener('click', async (e) => {
        e.stopPropagation();
        if (pl.tracks.length > 0) {
          playTrackFromList(pl.tracks, 0);
        } else if (isRemote) {
          try {
            const page = await api.fetchPlaylistPage({ id: pl.remoteId });
            pl.tracks = page.tracks || [];
            renderLibrary();
            if (pl.tracks.length > 0) playTrackFromList(pl.tracks, 0);
            else showToast(t('toastPlaylistEmpty'));
          } catch (err) {
            showToast(t('toastPlaylistError', { err: err.message }));
          }
        } else {
          showToast(t('toastPlaylistEmpty'));
        }
      });
      item.querySelector('.pl-del').addEventListener('click', (e) => {
        e.stopPropagation();
        store.playlists = store.playlists.filter((p) => p.id !== pl.id);
        persistState(true);
        renderLibrary();
      });
      item.addEventListener('click', () => openPlaylistView(pl));
      return item;
    },
  });
}

function openPlaylistModal(track = null) {
  pendingPlaylistTrack = track ? sanitizeTrack(track) : null;
  els.newPlaylistName.value = '';
  renderPlaylistPicker();
  els.playlistModal.classList.remove('hidden');
}

function renderPlaylistPicker() {
  els.playlistPickerList.innerHTML = '';
  if (store.playlists.length === 0) {
    els.playlistPickerList.innerHTML = `<div class="status-empty" style="padding:18px;">${escapeHtml(t('createFirstPlaylistHint'))}</div>`;
    return;
  }
  store.playlists.forEach((pl) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'playlist-card';
    btn.style.width = '100%';
    btn.style.textAlign = 'left';
    const exists = pendingPlaylistTrack && pl.tracks.some((item) => item.id === pendingPlaylistTrack.id);
    btn.innerHTML = `
      <span>${escapeHtml(pl.name)}</span>
      <span class="panel-sub">${escapeHtml(exists ? t('playlistAlreadyHas') : t('playlistTrackCountShort', { count: pl.tracks.length }))}</span>
    `;
    btn.addEventListener('click', () => {
      if (pendingPlaylistTrack) {
        if (!pl.tracks.some((item) => item.id === pendingPlaylistTrack.id)) {
          pl.tracks.push(pendingPlaylistTrack);
          persistState(true);
          renderLibrary();
          showToast(t('toastSavedToPlaylist', { name: pl.name }));
        } else {
          showToast(t('toastAlreadyInPlaylist', { name: pl.name }));
        }
      }
      els.playlistModal.classList.add('hidden');
    });
    els.playlistPickerList.appendChild(btn);
  });
}

// ============================================================================
// SEARCH AUTOCOMPLETE SUGGESTIONS
// ============================================================================

let suggestTimer = null;
function scheduleSuggestions(query) {
  if (suggestTimer) clearTimeout(suggestTimer);
  const q = query.trim();
  if (!q) {
    hideSuggestions();
    return;
  }
  suggestTimer = setTimeout(async () => {
    if (suggestionAbortCtrl) suggestionAbortCtrl.abort();
    suggestionAbortCtrl = new AbortController();
    try {
      const items = await api.fetchSuggestions(q, suggestionAbortCtrl.signal);
      if (els.searchInput.value.trim() !== q) return;
      renderSuggestions(items);
    } catch {
      // Ignore abort
    }
  }, 160);
}

function renderSuggestions(items) {
  currentSuggestions = items || [];
  suggestionIndex = -1;
  if (currentSuggestions.length === 0) {
    hideSuggestions();
    return;
  }
  els.suggestionsDropdown.innerHTML = '';
  currentSuggestions.forEach((text) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'suggestion-item';
    btn.textContent = text;
    btn.addEventListener('click', () => {
      els.searchInput.value = text;
      els.searchClearBtn.classList.remove('hidden');
      performSearch(text);
    });
    els.suggestionsDropdown.appendChild(btn);
  });
  els.suggestionsDropdown.classList.remove('hidden');
}

function hideSuggestions() {
  els.suggestionsDropdown.classList.add('hidden');
  currentSuggestions = [];
  suggestionIndex = -1;
}

// ============================================================================
// EVENT WIRING
// ============================================================================

function syncVolumeSliderVisual() {
  const muted = store.prefs.muted || store.prefs.volume === 0;
  const pct = muted ? 0 : Math.round((store.prefs.volume ?? 0.85) * 100);
  els.volumeSlider.style.setProperty('--vol-pct', `${pct}%`);
}

function updateVolumeIcons() {
  const muted = store.prefs.muted || store.prefs.volume === 0;
  els.volIconOn.classList.toggle('hidden', muted);
  els.volIconOff.classList.toggle('hidden', !muted);
  syncVolumeSliderVisual();
}

let activeTooltipTarget = null;
let tooltipHoverTimer = 0;

function resolveElementTooltip(el) {
  if (!el) return '';
  const rawTitle = el.getAttribute('title');
  if (rawTitle) {
    el.dataset.tooltip = rawTitle;
    el.removeAttribute('title');
    return rawTitle;
  }
  return el.dataset.tooltip || '';
}

function positionTooltip(target, text, immediate = false) {
  const tip = els.uiTooltip;
  if (!tip || !text) return;
  tip.textContent = text;
  tip.classList.remove('hidden');
  const rect = target.getBoundingClientRect();
  const tipRect = tip.getBoundingClientRect();
  const margin = 8;
  let left = rect.left + rect.width / 2 - tipRect.width / 2;
  left = Math.max(margin, Math.min(window.innerWidth - tipRect.width - margin, left));
  let top = rect.top - tipRect.height - 8;
  if (top < margin) {
    top = rect.bottom + 8;
  }
  tip.style.left = `${Math.round(left)}px`;
  tip.style.top = `${Math.round(top)}px`;
  if (immediate) {
    tip.classList.add('visible');
  } else {
    requestAnimationFrame(() => {
      if (activeTooltipTarget === target) {
        tip.classList.add('visible');
      }
    });
  }
}

function hideTooltip() {
  clearTimeout(tooltipHoverTimer);
  tooltipHoverTimer = 0;
  activeTooltipTarget = null;
  const tip = els.uiTooltip;
  if (!tip) return;
  tip.classList.remove('visible');
  tip.classList.add('hidden');
}

function refreshActiveTooltip(el) {
  if (!el || activeTooltipTarget !== el) return;
  const tip = els.uiTooltip;
  if (!tip || tip.classList.contains('hidden')) return;
  const text = resolveElementTooltip(el);
  if (!text) {
    hideTooltip();
    return;
  }
  positionTooltip(el, text, true);
}

function initTooltips() {
  if (!els.uiTooltip) return;
  document.addEventListener('pointerover', (e) => {
    if (e.pointerType === 'touch') return;
    const target = e.target?.closest?.('button[title], button[data-tooltip]');
    if (!target || target.closest('.toast')) {
      if (activeTooltipTarget) hideTooltip();
      return;
    }
    if (target === activeTooltipTarget) return;
    hideTooltip();
    activeTooltipTarget = target;
    resolveElementTooltip(target);
    tooltipHoverTimer = setTimeout(() => {
      if (activeTooltipTarget !== target || !target.isConnected) return;
      const msg = resolveElementTooltip(target);
      if (msg) positionTooltip(target, msg);
    }, 320);
  });

  document.addEventListener('pointerout', (e) => {
    if (!activeTooltipTarget) return;
    const related = e.relatedTarget;
    if (related && activeTooltipTarget.contains(related)) return;
    hideTooltip();
  });

  document.addEventListener('pointerdown', () => {
    if (
      activeTooltipTarget &&
      activeTooltipTarget.matches('#shuffle-btn, #repeat-btn, #zen-like-btn, #player-like-btn')
    ) {
      return;
    }
    hideTooltip();
  });

  document.addEventListener('scroll', hideTooltip, { passive: true, capture: true });
  document.addEventListener('keydown', hideTooltip);
  window.addEventListener('blur', hideTooltip);
}

function initAutoHideScrollbars() {
  const timers = new WeakMap();
  const IDLE_HOLD_MS = 950;

  const markScrolling = (el) => {
    if (!(el instanceof Element)) return;
    if (el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1) return;
    const prevTimer = timers.get(el);
    if (prevTimer) {
      clearTimeout(prevTimer);
    } else {
      el.classList.add('is-scrolling');
    }
    const nextTimer = setTimeout(() => {
      timers.delete(el);
      if (el.isConnected) {
        el.classList.remove('is-scrolling');
      }
    }, IDLE_HOLD_MS);
    timers.set(el, nextTimer);
  };

  document.addEventListener(
    'scroll',
    (e) => {
      const target = e.target === document ? document.scrollingElement : e.target;
      if (target) markScrolling(target);
    },
    { passive: true, capture: true }
  );
}

function updateRepeatShuffleUI() {
  els.shuffleBtn.classList.toggle('active', store.shuffle);
  els.repeatBtn.classList.toggle('active', store.repeat !== 'off');
  els.repeatOneBadge.classList.toggle('hidden', store.repeat !== 'one');
  els.repeatBtn.title = store.repeat === 'one'
    ? t('repeatOne')
    : store.repeat === 'all'
      ? t('repeatAll')
      : t('repeatOff');
  refreshActiveTooltip(els.repeatBtn);
}

function openNowPlayingDock(preferredTab = null) {
  dockOpen = true;
  if (preferredTab) setZenSideTab(preferredTab);
  syncDockVisibility();
  if (activeZenTab === 'lyrics') {
    const track = getCurrentTrack();
    if (track) loadLyricsForTrack(track.id);
  }
}

function toggleNowPlayingDock(preferredTab = null) {
  if (dockOpen) {
    if (preferredTab && activeZenTab !== preferredTab) {
      setZenSideTab(preferredTab);
      return;
    }
    dockOpen = false;
    syncDockVisibility();
  } else {
    openNowPlayingDock(preferredTab || 'queue');
  }
}

function bindEvents() {
  initTooltips();
  initAutoHideScrollbars();
  bindImageFallback(els.playerArt);
  bindImageFallback(els.zenArt);
  bindImageFallback(els.artistBannerAvatar);

  window.addEventListener('beforeunload', () => persistState(true));

  engine.addEventListener('loading', () => updatePlayStateIcons(true, true));
  engine.addEventListener('buffering', () => updatePlayStateIcons(true, false));
  engine.addEventListener('seeking', () => updatePlayStateIcons(true, engine.isPaused()));
  engine.addEventListener('seeked', () => {
    updatePlayStateIcons(false, engine.isPaused());
    store.lastPosition = Math.floor(engine.getCurrentTime());
    persistState();
  });
  engine.addEventListener('ready', () => updatePlayStateIcons(false, engine.isPaused()));
  engine.addEventListener('playing', () => {
    consecutiveErrors = 0;
    updatePlayStateIcons(false, false);
    highlightPlayingRows();
    visualizer.start();
    if (prefetchedPlaybackSeq !== playbackSeq) {
      maybePrefetchUpcoming();
    }
  });
  engine.addEventListener('paused', () => {
    updatePlayStateIcons(false, true);
    highlightPlayingRows();
    visualizer.stop();
    if (!engine._deferredUrl) {
      store.lastPosition = Math.floor(engine.getCurrentTime());
      persistState();
    }
  });
  engine.addEventListener('ended', () => {
    if (store.repeat === 'one') {
      const cur = getCurrentTrack();
      if (cur) recordHistory(cur);
      engine.seekTo(0);
      engine.play();
    } else {
      playNext(true);
    }
  });
  engine.addEventListener('time', (e) => {
    if (visualizer.visible && visualizer.enabled && !visualizer.rafId && !engine.isPaused()) {
      visualizer.start();
    }
    if (isSeekingDrag) return;
    const { current, duration, ratio, bufferedRatio } = e.detail;
    const nextCurrentText = formatTime(current);
    if (nextCurrentText !== lastTimeCurrentText) {
      lastTimeCurrentText = nextCurrentText;
      els.timeCurrent.textContent = nextCurrentText;
    }
    const nextTotalText = formatTime(duration);
    if (nextTotalText !== lastTimeTotalText) {
      lastTimeTotalText = nextTotalText;
      els.timeTotal.textContent = nextTotalText;
    }
    const ratioStr = Math.max(0, Math.min(1, ratio)).toFixed(4);
    if (ratioStr !== lastSeekRatioStr) {
      lastSeekRatioStr = ratioStr;
      els.seekFill.style.transform = `scaleX(${ratioStr})`;
      if (isSeekingDrag || els.seekBar.matches?.(':hover')) {
        els.seekThumb.style.left = `${(Number(ratioStr) * 100).toFixed(2)}%`;
      }
    }
    const bufRatioStr = Math.max(0, Math.min(1, bufferedRatio)).toFixed(4);
    if (bufRatioStr !== lastBufferRatioStr) {
      lastBufferRatioStr = bufRatioStr;
      els.seekBuffer.style.transform = `scaleX(${bufRatioStr})`;
    }

    const sec = Math.floor(current);
    if (sec !== lastSavedPosition && sec % 5 === 0) {
      lastSavedPosition = sec;
      store.lastPosition = sec;
      persistState();
    }
  });
  engine.addEventListener('buffer', (e) => {
    const bufRatioStr = Math.max(0, Math.min(1, e.detail.bufferedRatio || 0)).toFixed(4);
    if (bufRatioStr !== lastBufferRatioStr) {
      lastBufferRatioStr = bufRatioStr;
      els.seekBuffer.style.transform = `scaleX(${bufRatioStr})`;
    }
  });
  engine.addEventListener('streamerror', (e) => {
    const detail = e.detail || {};
    const current = getCurrentTrack();
    if (detail.track?.id && current?.id && detail.track.id !== current.id) return;
    if (!detail.loadSeq || detail.loadSeq !== engine._loadSeq) return;
    updatePlayStateIcons(false, true);
    consecutiveErrors += 1;
    if (consecutiveErrors <= 3 && store.queue.length > 1) {
      showToast(t('toastStreamAutoSkip'));
      playNext(true, { isErrorSkip: true });
    } else {
      showToast(t('toastStreamError'));
    }
  });

  engine.registerMediaHandlers({
    onNext: () => playNext(false),
    onPrev: () => playPrev(),
    onPlay: () => engine.play(),
    onPause: () => engine.pause(),
  });

  els.searchInput.addEventListener('input', () => {
    const val = els.searchInput.value;
    els.searchClearBtn.classList.toggle('hidden', val.length === 0);
    scheduleSuggestions(val);
  });

  els.searchInput.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' && currentSuggestions.length > 0) {
      e.preventDefault();
      suggestionIndex = (suggestionIndex + 1) % currentSuggestions.length;
      updateActiveSuggestion();
    } else if (e.key === 'ArrowUp' && currentSuggestions.length > 0) {
      e.preventDefault();
      suggestionIndex = (suggestionIndex - 1 + currentSuggestions.length) % currentSuggestions.length;
      updateActiveSuggestion();
    } else if (e.key === 'Escape') {
      hideSuggestions();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const chosen = suggestionIndex >= 0 ? currentSuggestions[suggestionIndex] : els.searchInput.value;
      if (chosen.trim()) {
        els.searchInput.value = chosen;
        performSearch(chosen);
      }
    }
  });

  function updateActiveSuggestion() {
    els.suggestionsDropdown.querySelectorAll('.suggestion-item').forEach((el, idx) => {
      el.classList.toggle('active', idx === suggestionIndex);
    });
  }

  document.addEventListener('click', (e) => {
    if (!e.target.closest('#search-wrap')) hideSuggestions();
    if (!e.target.closest('#pipeline-popover') && !e.target.closest('#pipeline-btn')) {
      els.pipelinePopover.classList.add('hidden');
    }
  });

  els.searchClearBtn.addEventListener('click', () => {
    els.searchInput.value = '';
    els.searchClearBtn.classList.add('hidden');
    els.searchFilterGroup.classList.add('hidden');
    hideSuggestions();
    els.searchInput.focus();
  });

  els.filterPills.forEach((pill) => {
    pill.addEventListener('click', () => {
      searchFilter = pill.dataset.filter;
      els.filterPills.forEach((p) => p.classList.toggle('active', p === pill));
      if (els.searchInput.value.trim() && activeView === 'results' && activeResultsMode === 'search') {
        performSearch(els.searchInput.value);
      }
    });
  });

  els.navBackBtn.addEventListener('click', goBack);
  els.brandBtn.addEventListener('click', refreshAllCategories);
  els.navHomeBtn.addEventListener('click', () => {
    if (activeView !== 'home') pushCurrentNavSnapshot();
    setView('home');
  });
  els.navExploreBtn.addEventListener('click', () => openExplore({ refresh: true }));

  els.libRecentBtn.addEventListener('click', () => openHistoryView());
  els.libLikesBtn.addEventListener('click', () => openLikesView());
  els.libCreatePlaylistBtn.addEventListener('click', () => openPlaylistModal(null));
  els.libArtistsToggleBtn.addEventListener('click', () => {
    libArtistsExpanded = !libArtistsExpanded;
    renderArtistsLibrary();
  });
  els.libArtistsList.addEventListener(
    'scroll',
    () => {
      if (!libArtistsExpanded) return;
      const nearBottom =
        els.libArtistsList.scrollTop + els.libArtistsList.clientHeight >= els.libArtistsList.scrollHeight - 60;
      if (nearBottom) {
        loadMoreSidebarArtists();
      }
    },
    { passive: true }
  );

  // Home Shelves
  els.playReplayBtn.addEventListener('click', () => playTrackFromList(replayPager.allTracks, 0));
  els.playHitsBtn.addEventListener('click', () => playTrackFromList(todaysHits, 0));
  els.playTopicBtn.addEventListener('click', () => {
    const list = topicTracksCache.get(activeTopicId)?.tracks || [];
    if (list.length > 0) playTrackFromList(list, 0);
  });
  const bindHorizontalEndLoader = (container, onReachEnd) => {
    let rafPending = false;
    container.addEventListener(
      'scroll',
      () => {
        if (rafPending) return;
        rafPending = true;
        requestAnimationFrame(() => {
          rafPending = false;
          if (container.scrollWidth <= container.clientWidth + 8) return;
          if (container.scrollLeft + container.clientWidth >= container.scrollWidth - 180) {
            onReachEnd();
          }
        });
      },
      { passive: true }
    );
  };
  bindHorizontalEndLoader(els.homeReplayGrid, loadMoreReplayShelf);
  bindHorizontalEndLoader(els.homeHitsGrid, loadMoreHitsShelf);
  bindHorizontalEndLoader(els.homeSmartGrid, loadMoreSmartRecommendations);
  bindHorizontalEndLoader(els.homeTopicGrid, loadMoreTopicTracks);
  bindHorizontalEndLoader(els.homeTopicPills, loadMoreTopicsCatalog);
  bindHorizontalEndLoader(els.homeArtistsGrid, loadMoreArtistsShelf);
  bindHorizontalEndLoader(els.homeFavoritesGrid, loadMoreFavoritesShelf);
  els.playSmartBtn.addEventListener('click', () => playTrackFromList(smartRecommendations, 0));
  const clearHistoryAll = () => {
    store.history = [];
    persistState(true);
    renderHomeShelves();
    renderLibrary();
    if (activeView === 'results' && activeResultsMode === 'history') {
      openHistoryView({ pushHistory: false });
    }
    showToast(t('toastHistoryCleared'));
  };
  els.clearHistoryResultsBtn.addEventListener('click', clearHistoryAll);
  els.playFavoritesBtn.addEventListener('click', () => playTrackFromList(store.likes, 0));

  // Results, Artist & Album actions
  els.playAllResultsBtn.addEventListener('click', () => playTrackFromList(currentResults, 0));
  els.downloadAllResultsBtn.addEventListener('click', toggleBatchDownloadResults);
  els.artistPlayAllBtn.addEventListener('click', () => playTrackFromList(currentResults, 0));
  els.artistShuffleBtn.addEventListener('click', () => {
    store.shuffle = true;
    persistState(true);
    updateRepeatShuffleUI();
    if (currentResults.length > 0) {
      const startIdx = Math.floor(Math.random() * currentResults.length);
      playTrackFromList(currentResults, startIdx);
    }
  });
  els.artistFollowBtn.addEventListener('click', () => {
    if (!currentArtistInfo?.name) return;
    const nowFollowed = toggleFollowArtist(currentArtistInfo);
    syncArtistFollowButton();
    syncArtistFollowButtons();
    renderLibrary();
    showToast(t(nowFollowed ? 'toastArtistFollowed' : 'toastArtistUnfollowed', { name: currentArtistInfo.name }));
  });
  els.albumSaveBtn.addEventListener('click', () => {
    if (!currentAlbumInfo?.id) return;
    const nowSaved = toggleSaveAlbum(currentAlbumInfo);
    syncAlbumSaveButton();
    renderLibrary();
    showToast(t(nowSaved ? 'toastAlbumSaved' : 'toastAlbumRemoved', { title: currentAlbumInfo.title }));
  });
  els.loadMoreResultsBtn.addEventListener('click', loadMoreResults);

  if ('IntersectionObserver' in window) {
    const resultsObserver = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting) && activeView === 'results') {
          loadMoreResults();
        }
      },
      { root: els.mainStage, rootMargin: '260px' }
    );
    resultsObserver.observe(els.resultsSentinel);

    const homeDynamicObserver = new IntersectionObserver(
      (entries) => {
        if (
          entries.some((entry) => entry.isIntersecting) &&
          activeView === 'home' &&
          !isRefreshingAll &&
          homeSectionsPager.hasMore &&
          !homeSectionsPager.loading
        ) {
          loadMoreHomeSectionsShelf();
        }
      },
      { root: els.mainStage, rootMargin: '280px' }
    );
    homeDynamicObserver.observe(els.homeDynamicSentinel);
  }

  els.mainStage.addEventListener(
    'scroll',
    () => {
      const nearBottom =
        els.mainStage.scrollTop + els.mainStage.clientHeight >= els.mainStage.scrollHeight - 280;
      if (!nearBottom) return;
      if (activeView === 'results' && resultsPager.hasMore && !resultsPager.loading) {
        loadMoreResults();
      } else if (
        activeView === 'home' &&
        !isRefreshingAll &&
        homeSectionsPager.hasMore &&
        !homeSectionsPager.loading
      ) {
        loadMoreHomeSectionsShelf();
      }
    },
    { passive: true }
  );

  // Now Playing Dock Queue & Tabs
  els.zenTabQueue.addEventListener('click', () => setZenSideTab('queue'));
  els.zenTabLyrics.addEventListener('click', () => setZenSideTab('lyrics'));
  els.loadMoreQueueBtn.addEventListener('click', () => loadMoreQueue(true));

  els.queueList.addEventListener('scroll', () => {
    if (!store.prefs.autoplay || isLoadingMoreQueue) return;
    const nearBottom = els.queueList.scrollTop + els.queueList.clientHeight >= els.queueList.scrollHeight - 80;
    if (nearBottom) {
      loadMoreQueue(false);
    }
  });

  els.autoplayToggle.addEventListener('change', () => {
    store.prefs.autoplay = els.autoplayToggle.checked;
    persistState(true);
    renderQueue();
    if (store.prefs.autoplay) {
      ensureAutoplayBuffer();
    }
    showToast(store.prefs.autoplay ? t('toastAutoplayOn') : t('toastAutoplayOff'));
  });

  els.clearUpcomingBtn.addEventListener('click', () => {
    const current = getCurrentTrack();
    if (!current) {
      store.queue = [];
      store.currentIndex = -1;
    } else {
      store.queue = [current];
      store.currentIndex = 0;
    }
    persistState(true);
    renderQueue();
    showToast(t('toastClearedUpcoming'));
  });

  els.saveQueuePlaylistBtn.addEventListener('click', () => {
    if (store.queue.length === 0) {
      showToast(t('toastQueueEmpty'));
      return;
    }
    const locale = store.prefs.language === 'vi' ? 'vi-VN' : 'en-US';
    const name = `MyMuse Mix ${new Date().toLocaleDateString(locale)}`;
    store.playlists.unshift({
      id: `pl_${Date.now()}`,
      name,
      tracks: store.queue.map(sanitizeTrack).filter(Boolean),
    });
    persistState(true);
    renderLibrary();
    showToast(t('toastSavedQueue', { count: store.queue.length, name }));
  });

  // Player Controls
  els.playPauseBtn.addEventListener('click', () => engine.togglePlay());
  els.restartBtn.addEventListener('click', (e) => {
    restartCurrentTrack({ forceReload: e.shiftKey });
  });
  els.nextBtn.addEventListener('click', () => playNext(false));
  els.prevBtn.addEventListener('click', () => playPrev());

  els.shuffleBtn.addEventListener('click', () => {
    store.shuffle = !store.shuffle;
    persistState(true);
    updateRepeatShuffleUI();
  });

  els.repeatBtn.addEventListener('click', () => {
    const order = ['off', 'all', 'one'];
    store.repeat = order[(order.indexOf(store.repeat) + 1) % order.length];
    persistState(true);
    updateRepeatShuffleUI();
  });

  els.playerLikeBtn.addEventListener('click', () => {
    const track = getCurrentTrack();
    if (!track) return;
    const nowLiked = toggleLike(track);
    syncLikeButtons();
    renderLibrary();
    renderHomeShelves();
    showToast(nowLiked ? t('toastAddedLike') : t('toastRemovedLike'));
  });

  els.playerDownloadBtn.addEventListener('click', () => {
    const track = getCurrentTrack();
    if (track) triggerMp3Download(track, els.playerDownloadBtn);
  });

  const calcRatio = (clientX) => {
    const rect = els.seekBar.getBoundingClientRect();
    if (rect.width <= 0) return 0;
    return Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
  };

  els.seekBar.addEventListener('pointerenter', () => {
    if (lastSeekRatioStr) {
      els.seekThumb.style.left = `${(Number(lastSeekRatioStr) * 100).toFixed(2)}%`;
    }
  });

  els.seekBar.addEventListener('pointerdown', (e) => {
    isSeekingDrag = true;
    els.seekBar.classList.add('dragging');
    els.seekBar.setPointerCapture(e.pointerId);
    const ratio = calcRatio(e.clientX);
    els.seekFill.style.transform = `scaleX(${ratio.toFixed(4)})`;
    els.seekThumb.style.left = `${(ratio * 100).toFixed(2)}%`;
  });

  els.seekBar.addEventListener('pointermove', (e) => {
    const ratio = calcRatio(e.clientX);
    const dur = engine.getDuration();
    if (dur > 0) {
      els.seekTooltip.textContent = formatTime(ratio * dur);
      els.seekTooltip.style.left = `${(ratio * 100).toFixed(2)}%`;
      els.seekTooltip.classList.remove('hidden');
    }
    if (isSeekingDrag) {
      els.seekFill.style.transform = `scaleX(${ratio.toFixed(4)})`;
      els.seekThumb.style.left = `${(ratio * 100).toFixed(2)}%`;
      els.timeCurrent.textContent = formatTime(ratio * dur);
    }
  });

  const finishSeekDrag = (e, commitSeek) => {
    if (!isSeekingDrag) return;
    isSeekingDrag = false;
    els.seekBar.classList.remove('dragging');
    if (commitSeek) {
      const ratio = calcRatio(e.clientX);
      engine.seekTo(ratio * engine.getDuration());
    }
  };

  els.seekBar.addEventListener('pointerup', (e) => finishSeekDrag(e, true));
  els.seekBar.addEventListener('pointercancel', (e) => finishSeekDrag(e, false));
  els.seekBar.addEventListener('pointerleave', () => {
    els.seekTooltip.classList.add('hidden');
  });
  els.seekBar.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowRight') {
      e.preventDefault();
      engine.seekBy(5);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      engine.seekBy(-5);
    }
  });

  els.volumeSlider.addEventListener('input', () => {
    const val = Number(els.volumeSlider.value);
    store.prefs.volume = val;
    store.prefs.muted = val === 0;
    engine.setVolume(val);
    engine.setMuted(store.prefs.muted);
    updateVolumeIcons();
    persistState();
  });

  els.muteBtn.addEventListener('click', () => {
    store.prefs.muted = !store.prefs.muted;
    engine.setMuted(store.prefs.muted);
    updateVolumeIcons();
    persistState();
  });

  // Docked Now Playing toggle
  els.playerArtBtn.addEventListener('click', () => toggleNowPlayingDock('queue'));
  els.playerTitle.addEventListener('click', () => toggleNowPlayingDock('queue'));
  els.playerTitle.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      toggleNowPlayingDock('queue');
    }
  });
  els.zenToggleBtn.addEventListener('click', () => toggleNowPlayingDock('queue'));
  els.zenExitBtn.addEventListener('click', () => {
    dockOpen = false;
    syncDockVisibility();
  });
  els.zenLikeBtn.addEventListener('click', () => els.playerLikeBtn.click());
  els.zenSavePlBtn.addEventListener('click', () => {
    const track = getCurrentTrack();
    if (track) openPlaylistModal(track);
  });
  els.zenDownloadBtn.addEventListener('click', () => {
    const track = getCurrentTrack();
    if (track) triggerMp3Download(track, els.zenDownloadBtn);
  });

  els.pipelineBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    els.pipelinePopover.classList.toggle('hidden');
  });
  els.closePipelinePopover.addEventListener('click', () => els.pipelinePopover.classList.add('hidden'));
  els.eqQuickPills.forEach((btn) => {
    btn.addEventListener('click', () => {
      store.prefs.eqPreset = btn.dataset.eq;
      persistState(true);
      syncEqPrefs();
      showToast(`Equalizer: ${btn.textContent}`);
    });
  });

  // Settings Modal & YouTube Account Controls
  const openSettingsModal = () => {
    els.personalizeModal.classList.remove('hidden');
    syncYouTubeAccountUI();
    refreshCacheStatsUI();
    refreshEngineStatsUI();
  };
  els.navPersonalizeBtn.addEventListener('click', openSettingsModal);
  els.ytAccountBtn.addEventListener('click', openSettingsModal);

  els.ytSigninBtn.addEventListener('click', async () => {
    if (!api.isTauriDesktop()) {
      const details = document.getElementById('yt-cookie-details');
      if (details) details.open = true;
      showToast(t('toastYtDesktopOnly'));
      return;
    }
    try {
      const status = await api.openYouTubeLoginNative();
      if (status?.signedIn) {
        els.ytCompleteLoginBtn.classList.add('hidden');
      } else {
        els.ytCompleteLoginBtn.classList.remove('hidden');
        showToast(t('toastYtLoginOpened'));
      }
    } catch (err) {
      showToast(t('toastYtSyncErr', { err: err?.message || String(err) }));
    }
  });

  els.ytCompleteLoginBtn.addEventListener('click', async () => {
    if (!api.isTauriDesktop()) return;
    els.ytCompleteLoginBtn.disabled = true;
    try {
      const dto = await api.completeYouTubeLoginNative();
      if (dto?.signedIn && !store.ytAccount?.signedIn) {
        setYouTubeAccountStatus(dto);
        syncYouTubeAccountUI();
        if (!ytSyncRunning) {
          await runYouTubeSync({ silent: false, refreshRecommendations: true });
        }
      }
    } catch (err) {
      showToast(t('toastYtSyncErr', { err: err?.message || String(err) }));
    } finally {
      els.ytCompleteLoginBtn.disabled = false;
    }
  });

  els.ytSyncNowBtn.addEventListener('click', () => {
    runYouTubeSync({ silent: false, refreshRecommendations: true });
  });

  els.ytImportCookieBtn.addEventListener('click', async () => {
    const raw = (els.ytCookieInput.value || '').trim();
    if (!raw || !api.isTauriDesktop()) return;
    els.ytImportCookieBtn.disabled = true;
    try {
      const dto = await api.importYouTubeCookiesNative(raw);
      els.ytCookieInput.value = '';
      if (dto?.signedIn && !store.ytAccount?.signedIn) {
        setYouTubeAccountStatus(dto);
        syncYouTubeAccountUI();
        if (!ytSyncRunning) {
          await runYouTubeSync({ silent: false, refreshRecommendations: true });
        }
      }
    } catch (err) {
      showToast(t('toastYtSyncErr', { err: err?.message || String(err) }));
    } finally {
      els.ytImportCookieBtn.disabled = false;
    }
  });

  els.ytSignoutBtn.addEventListener('click', async () => {
    try {
      if (api.isTauriDesktop()) {
        await api.logoutYouTubeNative();
      }
      clearYouTubeSyncDataOnLogout();
      homeSections = [];
      homeSectionsPager.cursor = null;
      homeSectionsPager.hasMore = false;
      syncYouTubeAccountUI();
      renderLibrary();
      await loadSmartRecommendations({ showFeedback: false, refresh: true });
      showToast(t('toastYtSignedOut'));
    } catch (err) {
      showToast(t('toastYtSyncErr', { err: err?.message || String(err) }));
    }
  });
  els.closePersonalizeBtn.addEventListener('click', () => {
    closeAllCustomSelects();
    els.personalizeModal.classList.add('hidden');
  });
  els.personalizeModal.addEventListener('click', (e) => {
    if (e.target === els.personalizeModal) {
      closeAllCustomSelects();
      els.personalizeModal.classList.add('hidden');
    }
  });

  els.langBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      store.prefs.language = btn.dataset.langChoice === 'vi' ? 'vi' : 'en';
      persistState(true);
      applyPreferences({ withTranslations: true });
    });
  });

  els.prefName.addEventListener('input', () => {
    store.prefs.displayName = els.prefName.value;
    persistState();
    syncHeroIdentityText();
  });
  els.prefSlogan.addEventListener('input', () => {
    store.prefs.slogan = els.prefSlogan.value;
    persistState();
    syncHeroIdentityText();
  });
  els.themeSwatches.forEach((btn) => {
    btn.addEventListener('click', () => {
      store.prefs.theme = btn.dataset.themeChoice;
      store.prefs.customAccent = '';
      persistState(true);
      syncThemeAndFontPrefs();
    });
  });
  els.prefAccent.addEventListener('input', () => {
    store.prefs.customAccent = els.prefAccent.value;
    persistState();
    syncAccentPrefs();
  });
  els.resetAccentBtn.addEventListener('click', () => {
    store.prefs.customAccent = '';
    persistState(true);
    syncAccentPrefs();
  });
  els.fontBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      store.prefs.font = btn.dataset.fontChoice;
      persistState(true);
      syncThemeAndFontPrefs();
    });
  });
  els.prefAura.addEventListener('change', () => {
    store.prefs.auraEnabled = els.prefAura.checked;
    persistState(true);
    syncAuraPrefs();
    const cur = getCurrentTrack();
    updateDynamicBackground(cur?.highResThumbnail || cur?.thumbnail);
  });
  els.prefVisualizer.addEventListener('change', () => {
    store.prefs.visualizerEnabled = els.prefVisualizer.checked;
    persistState(true);
    visualizer.setEnabled(store.prefs.visualizerEnabled);
  });
  els.prefStreamFormat.addEventListener('change', () => {
    store.prefs.streamFormat = els.prefStreamFormat.value;
    persistState(true);
    showToast(t('toastFormatUpdated'));
    const cur = getCurrentTrack();
    if (cur && !engine._deferredUrl) {
      const pos = Math.floor(engine.getCurrentTime());
      const wasPlaying = !engine.isPaused();
      startCurrentQueueTrack(wasPlaying, pos);
    }
  });
  els.prefMp3Bitrate.addEventListener('change', () => {
    store.prefs.mp3Bitrate = Number(els.prefMp3Bitrate.value);
    persistState(true);
  });
  els.prefNormalize.addEventListener('change', () => {
    store.prefs.normalizeAudio = els.prefNormalize.checked;
    persistState(true);
    engine.setNormalize(store.prefs.normalizeAudio);
  });

  els.checkYtdlpBtn.addEventListener('click', async () => {
    if (!api.isTauriDesktop()) return;
    els.checkYtdlpBtn.disabled = true;
    els.checkYtdlpBtn.textContent = t('checkingYtdlpBtn');
    try {
      const res = await api.checkYtdlpUpdateNow();
      await refreshEngineStatsUI();
      showToast(res.updated ? t('bootYtdlpUpdated') : t('bootUpToDate'));
    } catch (err) {
      showToast(String(err));
    } finally {
      els.checkYtdlpBtn.disabled = false;
      els.checkYtdlpBtn.textContent = t('checkYtdlpBtn');
    }
  });

  els.openDownloadsBtn.addEventListener('click', async () => {
    if (!api.isTauriDesktop()) return;
    try {
      await api.openDownloadsFolderNative();
    } catch (err) {
      showToast(String(err));
    }
  });

  els.clearCacheBtn.addEventListener('click', async () => {
    els.clearCacheBtn.disabled = true;
    els.clearCacheBtn.textContent = t('clearingCacheBtn');
    try {
      const res = await api.clearServerCache();
      preResolvedKeys.clear();
      await refreshCacheStatsUI();
      showToast(t('toastCacheCleared', {
        files: res.deletedFiles || 0,
        size: formatBytes(res.freedBytes || 0),
      }));
    } catch (err) {
      showToast(t('toastCacheClearErr', { err: err.message }));
    } finally {
      els.clearCacheBtn.disabled = false;
      els.clearCacheBtn.textContent = t('clearCacheBtn');
    }
  });

  els.exportDataBtn.addEventListener('click', async () => {
    const jsonText = exportPersonalData();
    const defaultName = `mymuse-profile-${new Date().toISOString().slice(0, 10)}.json`;
    if (api.isTauriDesktop()) {
      try {
        const res = await api.exportProfileNative(jsonText, defaultName);
        if (res === 'cancelled') return;
        if (res === true) {
          showToast(t('toastDataExported'));
          return;
        }
      } catch {
        // Fall back to browser download
      }
    }
    const blob = new Blob([jsonText], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = defaultName;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 2000);
    showToast(t('toastDataExported'));
  });

  els.importDataInput.addEventListener('change', async () => {
    const file = els.importDataInput.files?.[0];
    if (!file) return;
    try {
      const text = await file.text();
      importPersonalData(text);
      applyPreferences();
      renderHomeShelves();
      renderLibrary();
      showToast(t('toastDataImported'));
    } catch (err) {
      showToast(t('toastImportError', { err: err.message }));
    } finally {
      els.importDataInput.value = '';
    }
  });

  els.closePlaylistModal.addEventListener('click', () => els.playlistModal.classList.add('hidden'));
  els.playlistModal.addEventListener('click', (e) => {
    if (e.target === els.playlistModal) els.playlistModal.classList.add('hidden');
  });
  els.createPlaylistBtn.addEventListener('click', () => {
    const name = els.newPlaylistName.value.trim();
    if (!name) return;
    const newPl = { id: `pl_${Date.now()}`, name, tracks: [] };
    if (pendingPlaylistTrack) newPl.tracks.push(pendingPlaylistTrack);
    store.playlists.unshift(newPl);
    persistState(true);
    renderLibrary();
    renderPlaylistPicker();
    els.newPlaylistName.value = '';
    if (pendingPlaylistTrack) {
      els.playlistModal.classList.add('hidden');
      showToast(t('toastCreatedAndSaved', { name }));
    }
  });

  document.addEventListener('keydown', (e) => {
    const active = document.activeElement;
    const tag = active?.tagName;
    const inputType = active?.type?.toLowerCase();
    const typing =
      tag === 'TEXTAREA' ||
      tag === 'SELECT' ||
      (tag === 'INPUT' && inputType !== 'range' && inputType !== 'checkbox' && inputType !== 'color');

    if (e.key === 'Escape') {
      if (closeAllCustomSelects({ returnFocus: true })) {
        return;
      }
      if (!els.personalizeModal.classList.contains('hidden')) {
        closeAllCustomSelects();
        els.personalizeModal.classList.add('hidden');
        return;
      }
      if (!els.playlistModal.classList.contains('hidden')) {
        els.playlistModal.classList.add('hidden');
        return;
      }
      if (dockOpen && !typing) {
        dockOpen = false;
        syncDockVisibility();
        return;
      }
    }

    if (e.key === '/' && !typing) {
      e.preventDefault();
      els.searchInput.focus();
      els.searchInput.select();
      return;
    }

    if (typing) return;

    if (e.code === 'Space' || e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (getCurrentTrack()) engine.togglePlay();
    } else if (e.key.toLowerCase() === 'r') {
      e.preventDefault();
      restartCurrentTrack({ forceReload: e.shiftKey });
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      engine.seekBy(5);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      engine.seekBy(-5);
    } else if (e.key.toLowerCase() === 'l') {
      engine.seekBy(10);
    } else if (e.key.toLowerCase() === 'j') {
      engine.seekBy(-10);
    } else if (e.shiftKey && e.key.toLowerCase() === 'n') {
      playNext(false);
    } else if (e.shiftKey && e.key.toLowerCase() === 'p') {
      playPrev();
    } else if (e.key.toLowerCase() === 'm') {
      els.muteBtn.click();
    } else if (e.key.toLowerCase() === 'q' || e.key.toLowerCase() === 'z') {
      toggleNowPlayingDock('queue');
    } else if (e.key.toLowerCase() === 'd') {
      const track = getCurrentTrack();
      if (track) triggerMp3Download(track);
    }
  });
}

function applyBootProgress(prog) {
  if (!prog) return;
  const label = prog.statusKey ? t(prog.statusKey) : '';
  els.bootStatusText.textContent = prog.error
    ? `${label || prog.message}: ${prog.error}`
    : (label || prog.message || '');
  if (typeof prog.progressPercent === 'number') {
    els.bootProgressFill.style.width = `${Math.max(5, Math.min(100, prog.progressPercent))}%`;
  }
}

async function waitForDesktopBootstrap() {
  if (!api.isTauriDesktop()) {
    els.bootOverlay.classList.add('fade-out');
    return true;
  }

  let settled = false;
  let resolveReady;
  const readyPromise = new Promise((res) => {
    resolveReady = res;
  });

  const handleProgress = (prog) => {
    applyBootProgress(prog);
    if (!settled && prog?.stage === 'ready' && prog.baseUrl && prog.token) {
      settled = true;
      api.initDesktopApi({ baseUrl: prog.baseUrl, token: prog.token });
      resolveReady(true);
    } else if (!settled && prog?.stage === 'error') {
      settled = true;
      resolveReady(false);
    }
  };

  const unlisten = await api.listenTauri('startup-progress', (event) => {
    handleProgress(event?.payload);
  });

  try {
    const initial = await api.invokeTauri('get_startup_status');
    handleProgress(initial);
    if (!settled) {
      const srv = await api.invokeTauri('get_server_config').catch(() => null);
      if (srv?.baseUrl && srv?.token) {
        settled = true;
        api.initDesktopApi(srv);
        resolveReady(true);
      }
    }
  } catch {
    // Wait for event or polling fallback
  }

  const pollTimer = setInterval(async () => {
    if (settled) return;
    try {
      const srv = await api.invokeTauri('get_server_config');
      if (srv?.baseUrl && srv?.token) {
        settled = true;
        api.initDesktopApi(srv);
        resolveReady(true);
      }
    } catch {
      // Keep waiting
    }
  }, 150);

  const ok = await readyPromise;
  clearInterval(pollTimer);
  if (typeof unlisten === 'function') unlisten();

  if (ok) {
    setTimeout(() => {
      els.bootOverlay.classList.add('fade-out');
    }, 80);
  }
  return ok;
}

async function init() {
  initCustomSelects();
  updateDynamicBackground('');
  applyPreferences();
  syncYouTubeAccountUI();
  if (!store.ytAccount?.signedIn) {
    renderLibrary();
    renderHomeShelves();
  }
  syncSearchFilterVisibility();
  syncDockVisibility();
  updateRepeatShuffleUI();
  renderQueue();
  bindEvents();

  if (api.isTauriDesktop()) {
    api.listenTauri('youtube-auth-changed', (event) => {
      const dto = event?.payload;
      if (!dto) return;
      const wasSignedIn = Boolean(store.ytAccount?.signedIn);
      setYouTubeAccountStatus(dto);
      syncYouTubeAccountUI();
      if (dto.signedIn && (!wasSignedIn || !ytSyncRunning)) {
        showToast(t('toastYtConnected', { name: dto.accountName || t('ytConnectedFallback') }));
        runYouTubeSync({ silent: false, refreshRecommendations: true });
      }
    });
    api.listenTauri('youtube-auth-error', (event) => {
      const msg = event?.payload;
      if (msg) {
        showToast(t('toastYtSyncErr', { err: String(msg) }));
      }
    });
  }

  const ready = await waitForDesktopBootstrap();
  if (!ready) return;

  try {
    const ytStatus = await api.fetchYouTubeStatus();
    if (ytStatus?.signedIn) {
      setYouTubeAccountStatus(ytStatus);
      syncYouTubeAccountUI();
      // Prioritize single-pass live YouTube account sync + recommendations instead of hydrating local JSON
      const synced = await runYouTubeSync({ silent: true, refreshRecommendations: true });
      if (!synced) {
        renderLibrary();
        await loadSmartRecommendations({ showFeedback: false, refresh: false });
      }
    } else if (store.ytAccount?.signedIn) {
      clearYouTubeSyncDataOnLogout();
      syncYouTubeAccountUI();
      renderLibrary();
      loadSmartRecommendations({ showFeedback: false, refresh: false });
    } else {
      loadSmartRecommendations({ showFeedback: false, refresh: false });
    }
  } catch {
    renderLibrary();
    loadSmartRecommendations({ showFeedback: false, refresh: false });
  }

  const restored = getCurrentTrack();
  if (restored) {
    let resumePos = Number(store.lastPosition) || 0;
    const dur = Number(restored.durationSeconds) || 0;
    if (dur > 0 && resumePos >= Math.max(0, dur - 5)) {
      resumePos = 0;
      store.lastPosition = 0;
      persistState();
    }
    startCurrentQueueTrack(false, resumePos, { deferLoad: true });
  }
}

init();
