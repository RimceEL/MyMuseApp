use crate::cache::TTLCache;
use crate::config::{
    ARTIST_CACHE_TTL, CHARTS_CACHE_TTL, EXPLORE_CACHE_TTL, HOME_FEED_CACHE_TTL, LYRICS_CACHE_TTL,
    SEARCH_CACHE_TTL, SESSION_CACHE_TTL, SUGGESTIONS_CACHE_TTL, TOPIC_CACHE_TTL, UPNEXT_CACHE_TTL,
};
use crate::ytdlp::{AudioFormatInfo, ExtractedMedia};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::distributions::Alphanumeric;
use rand::Rng;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex as StdMutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, Mutex, RwLock};

const YTMUSIC_API_BASE: &str = "https://music.youtube.com/youtubei/v1";
const YTWEB_API_BASE: &str = "https://www.youtube.com/youtubei/v1";
const YT_SUGGESTIONS_URL: &str = "https://suggestqueries-clients6.youtube.com/complete/search";

const YTMUSIC_CLIENT_NAME: &str = "WEB_REMIX";
const YTMUSIC_CLIENT_ID: &str = "67";
const YTMUSIC_DEFAULT_VERSION: &str = "1.20250219.01.00";

const YTWEB_CLIENT_NAME: &str = "WEB";
const YTWEB_CLIENT_ID: &str = "1";
const YTWEB_DEFAULT_VERSION: &str = "2.20260623.01.00";

const DESKTOP_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const PARAM_MUSIC_SONG: &str = "EgWKAQIIAQ==";
const PARAM_MUSIC_VIDEO: &str = "EgWKAQIQAQ==";
const PARAM_MUSIC_ARTIST: &str = "EgWKAQIgAQ==";
const PARAM_YT_VIDEO: &str = "EgIQAQ==";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistDetail {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub artist_id: String,
    pub artist_details: Vec<ArtistDetail>,
    pub album: String,
    #[serde(default)]
    pub album_id: String,
    pub duration_seconds: u64,
    pub duration_text: String,
    pub thumbnail: String,
    pub high_res_thumbnail: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub is_explicit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: String,
    pub high_res_thumbnail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistInfo {
    pub id: String,
    pub name: String,
    pub thumbnail: String,
    pub subscribers: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub tracks: Vec<Track>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistProfileResult {
    pub artist: Option<ArtistInfo>,
    pub tracks: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumInfo {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub subtitle: String,
    pub thumbnail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumProfileResult {
    pub album: AlbumInfo,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeSection {
    pub title: String,
    pub tracks: Vec<Track>,
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistCard {
    pub id: String,
    pub name: String,
    pub thumbnail: String,
    pub subscribers: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicShelf {
    pub id: String,
    pub label: String,
    pub query: String,
    pub tracks: Vec<Track>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicPageResult {
    pub id: String,
    pub tracks: Vec<Track>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistPageResult {
    pub artists: Vec<ArtistCard>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationsResult {
    pub for_you: Vec<Track>,
    pub home_sections: Vec<HomeSection>,
    pub todays_hits: Vec<Track>,
    pub todays_hits_cursor: Option<String>,
    pub todays_hits_has_more: bool,
    pub topics: Vec<TopicShelf>,
    pub artists_for_you: Vec<ArtistCard>,
    pub artists_cursor: Option<String>,
    pub artists_has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsResult {
    pub lyrics: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SeedTrackInput {
    pub id: Option<String>,
    pub artist: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub play_count: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SeedArtistInput {
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
struct ChartsSnapshot {
    hit_tracks: Vec<Track>,
    top_artists: Vec<ArtistCard>,
}

#[derive(Debug, Clone, Default)]
pub struct TrackHint {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_seconds: Option<u64>,
}

#[derive(Debug, Clone)]
struct SearchSession {
    search_type: String,
    query: String,
    song_continuation: Option<String>,
    video_continuation: Option<String>,
    yt_continuation: Option<String>,
    seen_ids: HashSet<String>,
}

#[derive(Debug, Clone)]
struct CachedSearch {
    tracks: Vec<Track>,
    session_template: Option<SearchSession>,
}

#[derive(Debug, Clone)]
struct ArtistSession {
    artist: ArtistInfo,
    playlist_continuation: Option<String>,
    search_session: Option<SearchSession>,
    seen_ids: HashSet<String>,
}

#[derive(Debug, Clone)]
struct CachedArtist {
    artist: ArtistInfo,
    tracks: Vec<Track>,
    albums: Vec<AlbumSummary>,
    session_template: Option<ArtistSession>,
}

#[derive(Debug, Clone)]
struct ExploreSession {
    candidate_seeds: VecDeque<String>,
    artist_queries: VecDeque<String>,
    artist_scores: HashMap<String, f64>,
    skipped_ids: HashSet<String>,
    seen_ids: HashSet<String>,
    search_cursor: Option<String>,
    page: u8,
}

#[derive(Debug, Clone)]
struct SessionConfig {
    visitor_data: String,
    ytmusic_version: String,
    ytweb_version: String,
}

#[derive(Default)]
struct ClientHealth {
    failures: AtomicU32,
    cooldown_until_ms: AtomicU64,
}

impl ClientHealth {
    fn is_cooled_down(&self, now_ms: u64) -> bool {
        now_ms < self.cooldown_until_ms.load(Ordering::Relaxed)
    }

    fn record_success(&self) {
        self.failures.store(0, Ordering::Relaxed);
        self.cooldown_until_ms.store(0, Ordering::Relaxed);
    }

    fn record_client_block(&self, now_ms: u64) {
        let fails = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
        if fails >= 4 {
            // Brief 20s cooldown per client only after repeated block/network/403 errors
            self.cooldown_until_ms
                .store(now_ms + 20 * 1000, Ordering::Relaxed);
        }
    }
}

struct InflightMapGuard<'a, T: Clone> {
    map: &'a StdMutex<HashMap<String, broadcast::Sender<T>>>,
    key: String,
    done: bool,
}

impl<'a, T: Clone> InflightMapGuard<'a, T> {
    fn complete(mut self, res: &T) {
        self.done = true;
        let tx = {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key)
        };
        if let Some(tx) = tx {
            let _ = tx.send(res.clone());
        }
    }
}

impl<T: Clone> Drop for InflightMapGuard<'_, T> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
        }
    }
}

struct InflightOptGuard<'a, T: Clone> {
    slot: &'a StdMutex<Option<broadcast::Sender<T>>>,
    done: bool,
}

impl<'a, T: Clone> InflightOptGuard<'a, T> {
    fn complete(mut self, res: &T) {
        self.done = true;
        let tx = {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(res.clone());
        }
    }
}

impl<T: Clone> Drop for InflightOptGuard<'_, T> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            guard.take();
        }
    }
}

type InflightTrackMap = StdMutex<HashMap<String, broadcast::Sender<Result<Vec<Track>, String>>>>;

#[derive(Debug, Clone)]
struct ArtistCandidate {
    id: String,
    name: String,
    thumb: String,
    subscribers: String,
    score: f64,
    is_followed: bool,
}

#[derive(Debug, Clone)]
struct TopicSession {
    topic_id: String,
    search_query: String,
    search_cursor: Option<String>,
    buffered: Vec<Track>,
    seen_ids: HashSet<String>,
    skipped_ids: HashSet<String>,
    page: u8,
}

#[derive(Debug, Clone)]
struct HitsSession {
    buffered: Vec<Track>,
    search_cursors: VecDeque<String>,
    seen_ids: HashSet<String>,
    skipped_ids: HashSet<String>,
    page: u8,
}

#[derive(Debug, Clone)]
struct ArtistRecsSession {
    remaining: Vec<ArtistCandidate>,
    seen_names: HashSet<String>,
}

struct ArtistSeedContext<'a> {
    history: &'a [SeedTrackInput],
    likes: &'a [SeedTrackInput],
    followed_artists: &'a [SeedArtistInput],
    skipped_set: &'a HashSet<&'a str>,
}

pub struct InnertubeClient {
    http: Client,
    session: RwLock<SessionConfig>,
    search_cache: TTLCache<CachedSearch>,
    search_session_cache: TTLCache<SearchSession>,
    suggestions_cache: TTLCache<Vec<String>>,
    upnext_cache: TTLCache<Vec<Track>>,
    related_cache: TTLCache<Vec<Track>>,
    lyrics_cache: TTLCache<Option<LyricsResult>>,
    explore_cache: TTLCache<Vec<Track>>,
    explore_session_cache: TTLCache<ExploreSession>,
    home_feed_cache: TTLCache<Vec<HomeSection>>,
    charts_cache: TTLCache<ChartsSnapshot>,
    topic_cache: TTLCache<(Vec<Track>, Option<String>)>,
    topic_session_cache: TTLCache<TopicSession>,
    hits_session_cache: TTLCache<HitsSession>,
    artist_recs_session_cache: TTLCache<ArtistRecsSession>,
    playlist_tracks_cache: TTLCache<Vec<Track>>,
    artist_cache: TTLCache<CachedArtist>,
    artist_summary_cache: TTLCache<ArtistCard>,
    artist_session_cache: TTLCache<ArtistSession>,
    album_cache: TTLCache<AlbumProfileResult>,
    visionos_health: ClientHealth,
    vr_health: ClientHealth,
    ios_health: ClientHealth,
    android_health: ClientHealth,
    warmed_up: AtomicBool,
    warmup_attempted: AtomicBool,
    warmup_lock: Mutex<()>,
    inflight_search: StdMutex<HashMap<String, broadcast::Sender<Result<SearchResult, String>>>>,
    inflight_upnext: InflightTrackMap,
    inflight_explore: StdMutex<Option<broadcast::Sender<Result<Vec<Track>, String>>>>,
    inflight_home: StdMutex<Option<broadcast::Sender<Result<Vec<HomeSection>, String>>>>,
    inflight_charts: StdMutex<Option<broadcast::Sender<Result<ChartsSnapshot, String>>>>,
    inflight_topic: StdMutex<HashMap<String, broadcast::Sender<Result<(Vec<Track>, Option<String>), String>>>>,
}

impl InnertubeClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .tcp_nodelay(true)
            .pool_max_idle_per_host(6)
            .pool_idle_timeout(Duration::from_secs(45))
            .user_agent(DESKTOP_USER_AGENT)
            .build()
            .unwrap_or_else(|_| Client::new());

        let initial_session = SessionConfig {
            visitor_data: generate_visitor_data(),
            ytmusic_version: YTMUSIC_DEFAULT_VERSION.to_string(),
            ytweb_version: YTWEB_DEFAULT_VERSION.to_string(),
        };

        Self {
            http,
            session: RwLock::new(initial_session),
            search_cache: TTLCache::new(200, SEARCH_CACHE_TTL),
            search_session_cache: TTLCache::new(80, SESSION_CACHE_TTL),
            suggestions_cache: TTLCache::new(300, SUGGESTIONS_CACHE_TTL),
            upnext_cache: TTLCache::new(200, UPNEXT_CACHE_TTL),
            related_cache: TTLCache::new(200, UPNEXT_CACHE_TTL),
            lyrics_cache: TTLCache::new(200, LYRICS_CACHE_TTL),
            explore_cache: TTLCache::new(10, EXPLORE_CACHE_TTL),
            explore_session_cache: TTLCache::new(40, SESSION_CACHE_TTL),
            home_feed_cache: TTLCache::new(5, HOME_FEED_CACHE_TTL),
            charts_cache: TTLCache::new(4, CHARTS_CACHE_TTL),
            topic_cache: TTLCache::new(32, TOPIC_CACHE_TTL),
            topic_session_cache: TTLCache::new(60, SESSION_CACHE_TTL),
            hits_session_cache: TTLCache::new(20, SESSION_CACHE_TTL),
            artist_recs_session_cache: TTLCache::new(20, SESSION_CACHE_TTL),
            playlist_tracks_cache: TTLCache::new(16, CHARTS_CACHE_TTL),
            artist_cache: TTLCache::new(100, ARTIST_CACHE_TTL),
            artist_summary_cache: TTLCache::new(160, Duration::from_secs(60 * 60)),
            artist_session_cache: TTLCache::new(60, SESSION_CACHE_TTL),
            album_cache: TTLCache::new(100, ARTIST_CACHE_TTL),
            visionos_health: ClientHealth::default(),
            vr_health: ClientHealth::default(),
            ios_health: ClientHealth::default(),
            android_health: ClientHealth::default(),
            warmed_up: AtomicBool::new(false),
            warmup_attempted: AtomicBool::new(false),
            warmup_lock: Mutex::new(()),
            inflight_search: StdMutex::new(HashMap::new()),
            inflight_upnext: StdMutex::new(HashMap::new()),
            inflight_explore: StdMutex::new(None),
            inflight_home: StdMutex::new(None),
            inflight_charts: StdMutex::new(None),
            inflight_topic: StdMutex::new(HashMap::new()),
        }
    }

    /// Best-effort warm-up: pre-warms TLS to music + www.youtube.com and retrieves fresh `visitorData`.
    pub async fn warm_up(&self) {
        let _guard = self.warmup_lock.lock().await;
        self.warm_up_locked(Duration::from_secs(6)).await;
    }

    /// Ensures session `visitorData` from `sw.js_data` is ready before calling clients that
    /// reject synthetic visitor tokens (e.g. `VISIONOS`). Zero-cost atomic check once warmed.
    async fn ensure_warmed_up(&self) {
        if self.warmed_up.load(Ordering::Acquire) || self.warmup_attempted.load(Ordering::Acquire) {
            return;
        }
        let _guard = self.warmup_lock.lock().await;
        if self.warmed_up.load(Ordering::Acquire) || self.warmup_attempted.load(Ordering::Acquire) {
            return;
        }
        self.warm_up_locked(Duration::from_millis(2200)).await;
    }

    async fn warm_up_locked(&self, req_timeout: Duration) {
        self.warmup_attempted.store(true, Ordering::Release);
        let sw_fut = self
            .http
            .get("https://music.youtube.com/sw.js_data")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Referer", "https://music.youtube.com/sw.js")
            .timeout(req_timeout)
            .send();
        let ytweb_tls_fut = self
            .http
            .head("https://www.youtube.com/generate_204")
            .timeout(req_timeout.min(Duration::from_secs(4)))
            .send();

        let (res_opt, _) = tokio::join!(sw_fut, ytweb_tls_fut);
        let Ok(res) = res_opt else {
            return;
        };

        if !res.status().is_success() {
            return;
        }
        let Ok(text) = res.text().await else {
            return;
        };
        let trimmed = text.strip_prefix(")]}'").unwrap_or(&text).trim();
        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };

        let device_info = parsed
            .get(0)
            .and_then(|v| v.get(2))
            .and_then(|v| v.get(0))
            .and_then(|v| v.get(0));

        if let Some(info) = device_info {
            let mut guard = self.session.write().await;
            if let Some(vd) = info.get(13).and_then(|v| v.as_str()) {
                if !vd.is_empty() {
                    guard.visitor_data = vd.to_string();
                    self.warmed_up.store(true, Ordering::Release);
                }
            }
            if let Some(ver) = info.get(16).and_then(|v| v.as_str()) {
                if ver.starts_with("1.") {
                    guard.ytmusic_version = ver.to_string();
                } else if ver.starts_with("2.") {
                    guard.ytweb_version = ver.to_string();
                }
            }
        }
    }

    pub fn clear_metadata_caches(&self) {
        self.search_cache.clear();
        self.search_session_cache.clear();
        self.suggestions_cache.clear();
        self.upnext_cache.clear();
        self.related_cache.clear();
        self.lyrics_cache.clear();
        self.explore_cache.clear();
        self.explore_session_cache.clear();
        self.home_feed_cache.clear();
        self.charts_cache.clear();
        self.topic_cache.clear();
        self.topic_session_cache.clear();
        self.hits_session_cache.clear();
        self.artist_recs_session_cache.clear();
        self.playlist_tracks_cache.clear();
        self.artist_cache.clear();
        self.artist_summary_cache.clear();
        self.artist_session_cache.clear();
        self.album_cache.clear();
        self.visionos_health.record_success();
        self.vr_health.record_success();
        self.ios_health.record_success();
        self.android_health.record_success();
    }

    async fn post_innertube(
        &self,
        use_ytmusic: bool,
        endpoint: &str,
        mut payload: Value,
    ) -> Result<Value, String> {
        let sess = self.session.read().await.clone();
        let (base_url, origin, client_name, client_version, client_id) = if use_ytmusic {
            (
                YTMUSIC_API_BASE,
                "https://music.youtube.com",
                YTMUSIC_CLIENT_NAME,
                sess.ytmusic_version,
                YTMUSIC_CLIENT_ID,
            )
        } else {
            (
                YTWEB_API_BASE,
                "https://www.youtube.com",
                YTWEB_CLIENT_NAME,
                sess.ytweb_version,
                YTWEB_CLIENT_ID,
            )
        };

        let url = format!("{base_url}{endpoint}?prettyPrint=false&alt=json");
        let context = json!({
            "client": {
                "hl": "en",
                "gl": "US",
                "visitorData": sess.visitor_data,
                "clientName": client_name,
                "clientVersion": client_version,
                "platform": "DESKTOP",
                "osName": "Macintosh",
                "osVersion": "10_15_7",
                "browserName": "Chrome",
                "browserVersion": "131.0.0.0",
                "userAgent": DESKTOP_USER_AGENT,
                "originalUrl": origin,
            },
            "user": {
                "enableSafetyMode": false,
                "lockedSafetyMode": false
            },
            "request": {
                "useSsl": true,
                "internalExperimentFlags": []
            }
        });

        if let Some(obj) = payload.as_object_mut() {
            obj.insert("context".to_string(), context);
        }

        let res = self
            .http
            .post(&url)
            .header("Accept", "*/*")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Content-Type", "application/json")
            .header("Origin", origin)
            .header("Referer", format!("{origin}/"))
            .header("X-Origin", origin)
            .header("X-Goog-Visitor-Id", &sess.visitor_data)
            .header("X-Youtube-Client-Name", client_id)
            .header("X-Youtube-Client-Version", &client_version)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Innertube request error: {e}"))?;

        let status = res.status();
        if !status.is_success() {
            let body = res.text().await.unwrap_or_default();
            return Err(format!("Innertube HTTP {status}: {}", &body[..body.len().min(200)]));
        }

        res.json::<Value>()
            .await
            .map_err(|e| format!("Invalid Innertube JSON: {e}"))
    }

    pub async fn search_music(
        &self,
        query: &str,
        search_type: &str,
        cursor: &str,
    ) -> Result<SearchResult, String> {
        let normalized_type = match search_type {
            "songs" | "videos" | "all" => search_type,
            _ => "all",
        };

        if !cursor.is_empty() {
            let Some(session) = self.search_session_cache.get(cursor) else {
                return Ok(SearchResult {
                    tracks: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            };
            return self.continue_search_session(session).await;
        }

        let cache_key = format!("{normalized_type}:{}", query.trim().to_lowercase());
        if let Some(cached) = self.search_cache.get(&cache_key) {
            let next_cursor = cached.session_template.map(|mut tpl| {
                tpl.seen_ids = cached.tracks.iter().map(|t| t.id.clone()).collect();
                let cur = create_cursor_id("s");
                self.search_session_cache.set(cur.clone(), tpl);
                cur
            });
            return Ok(SearchResult {
                tracks: cached.tracks,
                has_more: next_cursor.is_some(),
                next_cursor,
            });
        }

        let mut rx_opt = None;
        {
            let mut guard = self
                .inflight_search
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.get(&cache_key) {
                rx_opt = Some(tx.subscribe());
            } else {
                let (tx, _) = broadcast::channel(1);
                guard.insert(cache_key.clone(), tx);
            }
        }
        if let Some(mut rx) = rx_opt {
            return rx
                .recv()
                .await
                .map_err(|_| "Search waiter dropped".to_string())?;
        }

        let guard = InflightMapGuard {
            map: &self.inflight_search,
            key: cache_key.clone(),
            done: false,
        };
        let res = self.search_music_uncached(query, normalized_type, &cache_key).await;
        guard.complete(&res);
        res
    }

    async fn search_music_uncached(
        &self,
        query: &str,
        normalized_type: &str,
        cache_key: &str,
    ) -> Result<SearchResult, String> {
        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut song_cont = None;
        let mut video_cont = None;
        let mut yt_cont = None;

        let push_items = |items: Vec<Track>, out: &mut Vec<Track>, seen_set: &mut HashSet<String>| {
            for t in items {
                if seen_set.insert(t.id.clone()) {
                    out.push(t);
                }
            }
        };

        match normalized_type {
            "songs" => {
                if let Ok((items, cont)) = self.ytmusic_search_shelf(query, PARAM_MUSIC_SONG, "song").await {
                    push_items(items, &mut tracks, &mut seen);
                    song_cont = cont;
                }
                if tracks.len() < 10 {
                    if let Ok((items, cont)) = self.ytmusic_search_shelf(query, PARAM_MUSIC_VIDEO, "video").await {
                        push_items(items, &mut tracks, &mut seen);
                        video_cont = cont;
                    }
                }
            }
            "videos" => {
                if let Ok((items, cont)) = self.ytmusic_search_shelf(query, PARAM_MUSIC_VIDEO, "video").await {
                    push_items(items, &mut tracks, &mut seen);
                    video_cont = cont;
                }
                if tracks.len() < 10 {
                    if let Ok((items, cont)) = self.ytweb_search_videos(query).await {
                        push_items(items, &mut tracks, &mut seen);
                        yt_cont = cont;
                    }
                }
            }
            _ => {
                let (song_res, video_res) = tokio::join!(
                    self.ytmusic_search_shelf(query, PARAM_MUSIC_SONG, "song"),
                    self.ytmusic_search_shelf(query, PARAM_MUSIC_VIDEO, "video")
                );
                if let Ok((items, cont)) = song_res {
                    push_items(items, &mut tracks, &mut seen);
                    song_cont = cont;
                }
                if let Ok((items, cont)) = video_res {
                    push_items(items, &mut tracks, &mut seen);
                    video_cont = cont;
                }
                if tracks.len() < 12 {
                    if let Ok((items, cont)) = self.ytweb_search_videos(query).await {
                        push_items(items, &mut tracks, &mut seen);
                        yt_cont = cont;
                    }
                }
            }
        }

        let has_more = song_cont.is_some() || video_cont.is_some() || yt_cont.is_some();
        let session_state = SearchSession {
            search_type: normalized_type.to_string(),
            query: query.to_string(),
            song_continuation: song_cont,
            video_continuation: video_cont,
            yt_continuation: yt_cont,
            seen_ids: seen,
        };

        let next_cursor = if has_more {
            let cur = create_cursor_id("s");
            self.search_session_cache.set(cur.clone(), session_state.clone());
            Some(cur)
        } else {
            None
        };

        if !tracks.is_empty() {
            self.search_cache.set(
                cache_key.to_string(),
                CachedSearch {
                    tracks: tracks.clone(),
                    session_template: if has_more { Some(session_state) } else { None },
                },
            );
        }

        Ok(SearchResult {
            tracks,
            next_cursor,
            has_more,
        })
    }

    async fn continue_search_session(&self, mut session: SearchSession) -> Result<SearchResult, String> {
        let mut new_tracks = Vec::new();

        for _ in 0..2 {
            if new_tracks.len() >= 12 {
                break;
            }
            let run_song = session.song_continuation.is_some();
            let run_video = session.video_continuation.is_some()
                && (session.search_type != "songs" || !run_song);

            if run_song || run_video {
                let song_fut = async {
                    if let Some(tok) = session.song_continuation.take() {
                        self.ytmusic_search_continuation(&tok, "song").await.ok()
                    } else {
                        None
                    }
                };
                let video_fut = async {
                    if run_video {
                        if let Some(tok) = session.video_continuation.take() {
                            self.ytmusic_search_continuation(&tok, "video").await.ok()
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                let (s_res, v_res) = tokio::join!(song_fut, video_fut);
                if let Some((items, next_tok)) = s_res {
                    session.song_continuation = next_tok;
                    for t in items {
                        if session.seen_ids.insert(t.id.clone()) {
                            new_tracks.push(t);
                        }
                    }
                }
                if let Some((items, next_tok)) = v_res {
                    session.video_continuation = next_tok;
                    for t in items {
                        if session.seen_ids.insert(t.id.clone()) {
                            new_tracks.push(t);
                        }
                    }
                }
            } else if let Some(tok) = session.yt_continuation.take() {
                if let Ok((items, next_tok)) = self.ytweb_search_continuation(&tok).await {
                    session.yt_continuation = next_tok;
                    for t in items {
                        if session.seen_ids.insert(t.id.clone()) {
                            new_tracks.push(t);
                        }
                    }
                }
            } else {
                break;
            }
        }

        if new_tracks.is_empty() && session.yt_continuation.is_none() && !session.query.is_empty() {
            if let Ok((items, next_tok)) = self.ytweb_search_videos(&session.query).await {
                session.yt_continuation = next_tok;
                for t in items {
                    if session.seen_ids.insert(t.id.clone()) {
                        new_tracks.push(t);
                    }
                }
            }
        }

        let has_more = (session.song_continuation.is_some()
            || session.video_continuation.is_some()
            || session.yt_continuation.is_some())
            && !new_tracks.is_empty();

        let next_cursor = if has_more {
            let cur = create_cursor_id("s");
            self.search_session_cache.set(cur.clone(), session);
            Some(cur)
        } else {
            None
        };

        Ok(SearchResult {
            tracks: new_tracks,
            next_cursor,
            has_more,
        })
    }

    async fn ytmusic_search_shelf(
        &self,
        query: &str,
        params: &str,
        fallback_type: &str,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let json = self
            .post_innertube(
                true,
                "/search",
                json!({
                    "query": query,
                    "params": params
                }),
            )
            .await?;

        let mut tracks = Vec::new();
        let mut continuation = None;

        let tabs = json
            .pointer("/contents/tabbedSearchResultsRenderer/tabs")
            .and_then(|v| v.as_array());
        if let Some(tabs) = tabs {
            let tab = tabs
                .iter()
                .find(|t| t.pointer("/tabRenderer/selected").and_then(|v| v.as_bool()) == Some(true))
                .or_else(|| tabs.first());

            if let Some(sections) = tab
                .and_then(|t| t.pointer("/tabRenderer/content/sectionListRenderer/contents"))
                .and_then(|v| v.as_array())
            {
                for sec in sections {
                    if let Some(shelf) = sec.get("musicShelfRenderer") {
                        if let Some(items) = shelf.get("contents").and_then(|v| v.as_array()) {
                            for item in items {
                                if let Some(track) = normalize_track(item, fallback_type) {
                                    tracks.push(track);
                                }
                            }
                        }
                        if continuation.is_none() {
                            continuation = extract_continuation_token(shelf);
                        }
                    } else if let Some(card) = sec.get("musicCardShelfRenderer") {
                        if let Some(items) = card.get("contents").and_then(|v| v.as_array()) {
                            for item in items {
                                if let Some(track) = normalize_track(item, fallback_type) {
                                    tracks.push(track);
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok((tracks, continuation))
    }

    async fn ytmusic_search_continuation(
        &self,
        continuation: &str,
        fallback_type: &str,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let json = self
            .post_innertube(
                true,
                "/search",
                json!({ "continuation": continuation }),
            )
            .await?;

        let shelf = json.pointer("/continuationContents/musicShelfContinuation");
        let mut tracks = Vec::new();
        if let Some(items) = shelf.and_then(|s| s.get("contents")).and_then(|v| v.as_array()) {
            for item in items {
                if let Some(track) = normalize_track(item, fallback_type) {
                    tracks.push(track);
                }
            }
        }
        let next_cont = shelf.and_then(extract_continuation_token);
        Ok((tracks, next_cont))
    }

    async fn ytweb_search_videos(&self, query: &str) -> Result<(Vec<Track>, Option<String>), String> {
        let json = self
            .post_innertube(
                false,
                "/search",
                json!({
                    "query": query,
                    "params": PARAM_YT_VIDEO
                }),
            )
            .await?;

        let mut tracks = Vec::new();
        let mut continuation = None;

        if let Some(sections) = json
            .pointer("/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents")
            .and_then(|v| v.as_array())
        {
            for sec in sections {
                if let Some(items) = sec.pointer("/itemSectionRenderer/contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(track) = normalize_track(item, "video") {
                            tracks.push(track);
                        }
                    }
                }
                if continuation.is_none() {
                    continuation = sec
                        .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                }
            }
        }

        Ok((tracks, continuation))
    }

    async fn ytweb_search_continuation(
        &self,
        continuation: &str,
    ) -> Result<(Vec<Track>, Option<String>), String> {
        let json = self
            .post_innertube(
                false,
                "/search",
                json!({ "continuation": continuation }),
            )
            .await?;

        let mut tracks = Vec::new();
        let mut next_cont = None;

        if let Some(cmds) = json.get("onResponseReceivedCommands").and_then(|v| v.as_array()) {
            for cmd in cmds {
                if let Some(items) = cmd
                    .pointer("/appendContinuationItemsAction/continuationItems")
                    .and_then(|v| v.as_array())
                {
                    for entry in items {
                        if let Some(sec_items) =
                            entry.pointer("/itemSectionRenderer/contents").and_then(|v| v.as_array())
                        {
                            for item in sec_items {
                                if let Some(track) = normalize_track(item, "video") {
                                    tracks.push(track);
                                }
                            }
                        } else if let Some(track) = normalize_track(entry, "video") {
                            tracks.push(track);
                        }
                        if next_cont.is_none() {
                            next_cont = entry
                                .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                        }
                    }
                }
            }
        }

        Ok((tracks, next_cont))
    }

    pub async fn get_artist_profile(
        &self,
        artist_id: &str,
        name: &str,
        cursor: &str,
    ) -> Result<ArtistProfileResult, String> {
        if !cursor.is_empty() {
            let Some(mut session) = self.artist_session_cache.get(cursor) else {
                return Ok(ArtistProfileResult {
                    artist: None,
                    tracks: vec![],
                    albums: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            };

            let mut tracks = Vec::new();
            if let Some(tok) = session.playlist_continuation.take() {
                if let Ok(res) = self
                    .post_innertube(true, "/browse", json!({ "continuation": tok }))
                    .await
                {
                    let shelf = res
                        .pointer("/continuationContents/musicPlaylistShelfContinuation")
                        .or_else(|| res.pointer("/continuationContents/musicShelfContinuation"));
                    if let Some(items) = shelf.and_then(|s| s.get("contents")).and_then(|v| v.as_array()) {
                        for item in items {
                            if let Some(t) = normalize_track(item, "song") {
                                if session.seen_ids.insert(t.id.clone()) {
                                    tracks.push(t);
                                }
                            }
                        }
                    }
                    session.playlist_continuation = shelf.and_then(extract_continuation_token);
                }
            }

            if tracks.len() < 8 {
                if let Some(search_sess) = session.search_session.take() {
                    if let Ok(cont) = self.continue_search_session(search_sess.clone()).await {
                        for t in cont.tracks {
                            if session.seen_ids.insert(t.id.clone()) {
                                tracks.push(t);
                            }
                        }
                        if cont.has_more {
                            if let Some(next_cur) = cont.next_cursor {
                                session.search_session = self.search_session_cache.get(&next_cur);
                            }
                        }
                    }
                }
            }

            let has_more =
                (session.playlist_continuation.is_some() || session.search_session.is_some())
                    && !tracks.is_empty();
            let next_cursor = if has_more {
                let cur = create_cursor_id("a");
                self.artist_session_cache.set(cur.clone(), session.clone());
                Some(cur)
            } else {
                None
            };

            return Ok(ArtistProfileResult {
                artist: Some(session.artist),
                tracks,
                albums: vec![],
                next_cursor,
                has_more,
            });
        }

        let clean_id = artist_id.trim();
        let clean_name = name.trim();
        let cache_key = format!("{clean_id}:{}", clean_name.to_lowercase());

        if let Some(cached) = self.artist_cache.get(&cache_key) {
            let next_cursor = cached.session_template.map(|mut tpl| {
                tpl.seen_ids = cached.tracks.iter().map(|t| t.id.clone()).collect();
                let cur = create_cursor_id("a");
                self.artist_session_cache.set(cur.clone(), tpl);
                cur
            });
            let has_more = next_cursor.is_some();
            return Ok(ArtistProfileResult {
                artist: Some(cached.artist),
                tracks: cached.tracks,
                albums: cached.albums,
                next_cursor,
                has_more,
            });
        }

        let mut resolved_id = if is_valid_artist_id(clean_id) {
            clean_id.to_string()
        } else {
            String::new()
        };

        if resolved_id.is_empty() && !clean_name.is_empty() {
            if let Ok(json) = self
                .post_innertube(
                    true,
                    "/search",
                    json!({ "query": clean_name, "params": PARAM_MUSIC_ARTIST }),
                )
                .await
            {
                if let Some(first) = find_first_artist_browse_id(&json) {
                    if is_valid_artist_id(&first) {
                        resolved_id = first;
                    }
                }
            }
        }

        let mut artist_info = ArtistInfo {
            id: resolved_id.clone(),
            name: if clean_name.is_empty() {
                "Artist".to_string()
            } else {
                clean_name.to_string()
            },
            thumbnail: String::new(),
            subscribers: String::new(),
            description: String::new(),
        };

        let mut seen = HashSet::new();
        let mut tracks = Vec::new();
        let mut albums = Vec::new();
        let mut playlist_continuation = None;

        if !resolved_id.is_empty() {
            if let Ok(page) = self
                .post_innertube(true, "/browse", json!({ "browseId": resolved_id }))
                .await
            {
                artist_info = parse_artist_header_info(&page, &resolved_id, &artist_info.name);

                if let Some(sections) = page
                    .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
                    .and_then(|v| v.as_array())
                {
                    let mut top_songs_browse: Option<(String, Option<String>)> = None;

                    for sec in sections {
                        if let Some(shelf) = sec.get("musicShelfRenderer") {
                            let title = extract_text(shelf.get("title"));
                            let is_video_sec = title.to_lowercase().contains("video");
                            if let Some(items) = shelf.get("contents").and_then(|v| v.as_array()) {
                                for item in items {
                                    if let Some(t) = normalize_track(
                                        item,
                                        if is_video_sec { "video" } else { "song" },
                                    ) {
                                        if seen.insert(t.id.clone()) {
                                            tracks.push(t);
                                        }
                                    }
                                }
                            }
                            if top_songs_browse.is_none() {
                                if let Some(bid) = shelf
                                    .pointer("/bottomEndpoint/browseEndpoint/browseId")
                                    .and_then(|v| v.as_str())
                                {
                                    let params = shelf
                                        .pointer("/bottomEndpoint/browseEndpoint/params")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string());
                                    top_songs_browse = Some((bid.to_string(), params));
                                }
                            }
                        } else if let Some(carousel) = sec.get("musicCarouselShelfRenderer") {
                            let sec_title = extract_text(
                                carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"),
                            );
                            let sec_lower = sec_title.to_lowercase();
                            let is_album_sec = sec_lower.contains("album")
                                || sec_lower.contains("single")
                                || sec_lower.contains("ep");
                            let is_video_sec = sec_lower.contains("video");

                            if let Some(items) = carousel.get("contents").and_then(|v| v.as_array()) {
                                for item in items {
                                    let row = item.get("musicTwoRowItemRenderer").unwrap_or(item);
                                    let page_type = row
                                        .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    if is_album_sec || page_type == "MUSIC_PAGE_TYPE_ALBUM" {
                                        let album_title = extract_text(row.get("title"));
                                        if !album_title.is_empty() {
                                            let (thumb, hi_thumb) = extract_thumbnails(row, "");
                                            let subtitle = extract_text(row.get("subtitle"));
                                            let id = row
                                                .pointer("/navigationEndpoint/browseEndpoint/browseId")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .to_string();
                                            albums.push(AlbumSummary {
                                                id,
                                                title: album_title,
                                                subtitle,
                                                thumbnail: if hi_thumb.is_empty() {
                                                    thumb
                                                } else {
                                                    hi_thumb
                                                },
                                            });
                                        }
                                    } else if let Some(t) = normalize_track(
                                        item,
                                        if is_video_sec { "video" } else { "song" },
                                    ) {
                                        if seen.insert(t.id.clone()) {
                                            tracks.push(t);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some((bid, params)) = top_songs_browse {
                        let mut body = json!({ "browseId": bid });
                        if let Some(p) = params {
                            if let Some(obj) = body.as_object_mut() {
                                obj.insert("params".to_string(), Value::String(p));
                            }
                        }
                        if let Ok(pl_page) = self.post_innertube(true, "/browse", body).await {
                            if let Some(pl_shelf) = find_first_key(&pl_page, "musicPlaylistShelfRenderer") {
                                if let Some(items) = pl_shelf.get("contents").and_then(|v| v.as_array()) {
                                    for item in items {
                                        if let Some(t) = normalize_track(item, "song") {
                                            if seen.insert(t.id.clone()) {
                                                tracks.push(t);
                                            }
                                        }
                                    }
                                }
                                playlist_continuation = extract_continuation_token(pl_shelf);
                            }
                        }
                    }
                }
            }
        }

        // Supplement with music search so artist pages are always rich & paginated
        let mut search_session = None;
        let search_query = if !artist_info.name.is_empty() {
            artist_info.name.clone()
        } else {
            clean_name.to_string()
        };
        if !search_query.is_empty() {
            if let Ok((found, cont)) = self
                .ytmusic_search_shelf(&search_query, PARAM_MUSIC_SONG, "song")
                .await
            {
                let needle = search_query.to_lowercase();
                let mut matched = Vec::new();
                let mut others = Vec::new();
                for t in found {
                    if seen.contains(&t.id) {
                        continue;
                    }
                    let matches_artist = (!resolved_id.is_empty()
                        && t.artist_details.iter().any(|a| a.id == resolved_id))
                        || t.artist.to_lowercase().contains(&needle);
                    if matches_artist {
                        matched.push(t);
                    } else {
                        others.push(t);
                    }
                }
                for t in matched {
                    if seen.insert(t.id.clone()) {
                        tracks.push(t);
                    }
                }
                if tracks.len() < 10 {
                    for t in others {
                        if seen.insert(t.id.clone()) {
                            tracks.push(t);
                        }
                    }
                }
                if cont.is_some() {
                    search_session = Some(SearchSession {
                        search_type: "songs".to_string(),
                        query: search_query,
                        song_continuation: cont,
                        video_continuation: None,
                        yt_continuation: None,
                        seen_ids: seen.clone(),
                    });
                }
            }
        }

        if artist_info.thumbnail.is_empty() {
            if let Some(first) = tracks.first() {
                artist_info.thumbnail = if first.high_res_thumbnail.is_empty() {
                    first.thumbnail.clone()
                } else {
                    first.high_res_thumbnail.clone()
                };
            }
        }

        albums.truncate(12);
        let has_more = playlist_continuation.is_some() || search_session.is_some();
        let session_tpl = if has_more {
            Some(ArtistSession {
                artist: artist_info.clone(),
                playlist_continuation,
                search_session,
                seen_ids: tracks.iter().map(|t| t.id.clone()).collect(),
            })
        } else {
            None
        };

        let next_cursor = session_tpl.as_ref().map(|tpl| {
            let cur = create_cursor_id("a");
            self.artist_session_cache.set(cur.clone(), tpl.clone());
            cur
        });

        if !tracks.is_empty() {
            self.artist_cache.set(
                cache_key,
                CachedArtist {
                    artist: artist_info.clone(),
                    tracks: tracks.clone(),
                    albums: albums.clone(),
                    session_template: session_tpl,
                },
            );
        }

        Ok(ArtistProfileResult {
            artist: Some(artist_info),
            tracks,
            albums,
            next_cursor,
            has_more,
        })
    }

    pub async fn get_search_suggestions(&self, query: &str) -> Vec<String> {
        let q = query.trim();
        if q.is_empty() {
            return vec![];
        }
        let cache_key = q.to_lowercase();
        if let Some(cached) = self.suggestions_cache.get(&cache_key) {
            return cached;
        }

        let mut suggestions = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(json) = self
            .post_innertube(
                true,
                "/music/get_search_suggestions",
                json!({ "input": q }),
            )
            .await
        {
            if let Some(sections) = json.get("contents").and_then(|v| v.as_array()) {
                for sec in sections {
                    if let Some(items) = sec
                        .pointer("/searchSuggestionsSectionRenderer/contents")
                        .and_then(|v| v.as_array())
                    {
                        for item in items {
                            let text = extract_text(
                                item.pointer("/searchSuggestionRenderer/suggestion"),
                            );
                            if !text.is_empty() && seen.insert(text.to_lowercase()) {
                                suggestions.push(text);
                            }
                        }
                    }
                }
            }
        }

        if suggestions.len() < 4 {
            if let Ok(res) = self
                .http
                .get(YT_SUGGESTIONS_URL)
                .query(&[("client", "firefox"), ("ds", "yt"), ("q", q)])
                .timeout(Duration::from_secs(4))
                .send()
                .await
            {
                if let Ok(arr) = res.json::<Value>().await {
                    if let Some(list) = arr.get(1).and_then(|v| v.as_array()) {
                        for item in list {
                            if let Some(s) = item.as_str() {
                                let clean = s.trim();
                                if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
                                    suggestions.push(clean.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }

        suggestions.truncate(8);
        self.suggestions_cache.set(cache_key, suggestions.clone());
        suggestions
    }

    pub async fn get_related_tracks(&self, video_id: &str) -> Vec<Track> {
        if let Some(cached) = self.related_cache.get(video_id) {
            return cached;
        }

        let Ok(next_json) = self
            .post_innertube(
                true,
                "/next",
                json!({ "videoId": video_id, "isAudioOnly": true }),
            )
            .await
        else {
            return vec![];
        };

        let Some(browse_id) =
            find_watch_tab_browse_id(&next_json, "MUSIC_PAGE_TYPE_TRACK_RELATED")
        else {
            return vec![];
        };

        let Ok(browse_json) = self
            .post_innertube(true, "/browse", json!({ "browseId": browse_id }))
            .await
        else {
            return vec![];
        };

        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(video_id.to_string());

        if let Some(sections) = browse_json
            .pointer("/contents/sectionListRenderer/contents")
            .and_then(|v| v.as_array())
        {
            for sec in sections {
                let items = sec
                    .pointer("/musicCarouselShelfRenderer/contents")
                    .or_else(|| sec.pointer("/musicShelfRenderer/contents"))
                    .and_then(|v| v.as_array());
                if let Some(items) = items {
                    for item in items {
                        if let Some(t) = normalize_track(item, "song") {
                            if seen.insert(t.id.clone()) {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }
        }

        if !tracks.is_empty() {
            self.related_cache.set(video_id.to_string(), tracks.clone());
        }
        tracks
    }

    pub async fn get_up_next_queue(
        &self,
        video_id: &str,
        exclude_ids: &[String],
        skipped_ids: &[String],
        limit: usize,
    ) -> Result<Vec<Track>, String> {
        let mut strict_excluded: HashSet<String> = exclude_ids.iter().cloned().collect();
        strict_excluded.insert(video_id.to_string());
        for s in skipped_ids {
            strict_excluded.insert(s.clone());
        }

        let mut skipped_only: HashSet<String> = skipped_ids.iter().cloned().collect();
        skipped_only.insert(video_id.to_string());

        let base_queue = if let Some(cached) = self.upnext_cache.get(video_id) {
            cached
        } else {
            let mut rx_opt = None;
            {
                let mut guard = self
                    .inflight_upnext
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(tx) = guard.get(video_id) {
                    rx_opt = Some(tx.subscribe());
                } else {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(video_id.to_string(), tx);
                }
            }

            if let Some(mut rx) = rx_opt {
                rx.recv()
                    .await
                    .map_err(|_| "UpNext waiter dropped".to_string())??
            } else {
                let guard = InflightMapGuard {
                    map: &self.inflight_upnext,
                    key: video_id.to_string(),
                    done: false,
                };
                let res = self.fetch_base_upnext(video_id).await;
                guard.complete(&res);
                res?
            }
        };

        let mut filtered: Vec<Track> = base_queue
            .iter()
            .filter(|t| !strict_excluded.contains(&t.id))
            .cloned()
            .collect();

        if filtered.len() < limit.min(5) && !base_queue.is_empty() {
            let pivot_idx = (base_queue.len() - 1).min(5);
            let pivot_id = &base_queue[pivot_idx].id;
            if pivot_id != video_id {
                let deeper = self.get_related_tracks(pivot_id).await;
                for t in deeper {
                    if !strict_excluded.contains(&t.id)
                        && !filtered.iter().any(|x| x.id == t.id)
                    {
                        filtered.push(t);
                    }
                }
            }
        }

        if filtered.len() < 5 {
            if let Ok(explore) = self.get_explore_feed().await {
                for t in explore {
                    if !strict_excluded.contains(&t.id)
                        && !filtered.iter().any(|x| x.id == t.id)
                    {
                        filtered.push(t);
                    }
                }
            }
        }

        if filtered.is_empty() && !base_queue.is_empty() {
            filtered = base_queue
                .iter()
                .filter(|t| !skipped_only.contains(&t.id))
                .cloned()
                .collect();
        }

        filtered.truncate(limit);
        Ok(filtered)
    }

    async fn fetch_base_upnext(&self, video_id: &str) -> Result<Vec<Track>, String> {
        let (next_res, related_res) = tokio::join!(
            self.post_innertube(
                true,
                "/next",
                json!({ "videoId": video_id, "isAudioOnly": true }),
            ),
            self.get_related_tracks(video_id)
        );

        let mut collected = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(video_id.to_string());

        if let Ok(next_json) = next_res {
            if let Some(mut panel) = extract_playlist_panel(&next_json) {
                let playlist_id_missing = panel
                    .get("playlistId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.is_empty())
                    .unwrap_or(true);

                // Resolve automix radio playlist if initial panel is only a preview item
                if playlist_id_missing {
                    if let Some((auto_pl, auto_params)) = find_automix_endpoint(&panel) {
                        let mut body = json!({
                            "videoId": video_id,
                            "playlistId": auto_pl,
                            "isAudioOnly": true
                        });
                        if let Some(p) = auto_params {
                            if let Some(obj) = body.as_object_mut() {
                                obj.insert("params".to_string(), Value::String(p));
                            }
                        }
                        if let Ok(auto_json) = self.post_innertube(true, "/next", body).await {
                            if let Some(auto_panel) = extract_playlist_panel(&auto_json) {
                                panel = auto_panel;
                            }
                        }
                    }
                }

                if let Some(items) = panel.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(t) = normalize_track(item, "song") {
                            if seen.insert(t.id.clone()) {
                                collected.push(t);
                            }
                        }
                    }
                }

                let playlist_id = panel
                    .get("playlistId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let mut cont_token = extract_radio_continuation_token(&panel);

                for _ in 0..2 {
                    if collected.len() >= 25 {
                        break;
                    }
                    let Some(tok) = cont_token.take() else {
                        break;
                    };
                    let mut body = json!({
                        "continuation": tok,
                        "isAudioOnly": true
                    });
                    if let Some(ref pid) = playlist_id {
                        if let Some(obj) = body.as_object_mut() {
                            obj.insert("playlistId".to_string(), Value::String(pid.clone()));
                        }
                    }
                    let Ok(cont_json) = self.post_innertube(true, "/next", body).await else {
                        break;
                    };
                    let Some(cont_panel) = cont_json
                        .pointer("/continuationContents/playlistPanelContinuation")
                        .cloned()
                        .or_else(|| extract_playlist_panel(&cont_json))
                    else {
                        break;
                    };
                    let Some(items) = cont_panel.get("contents").and_then(|v| v.as_array()) else {
                        break;
                    };
                    if items.is_empty() {
                        break;
                    }
                    for item in items {
                        if let Some(t) = normalize_track(item, "song") {
                            if seen.insert(t.id.clone()) {
                                collected.push(t);
                            }
                        }
                    }
                    cont_token = extract_radio_continuation_token(&cont_panel);
                }
            }
        }

        for t in related_res {
            if seen.insert(t.id.clone()) {
                collected.push(t);
            }
        }

        if !collected.is_empty() {
            self.upnext_cache.set(video_id.to_string(), collected.clone());
        }
        Ok(collected)
    }

    pub async fn get_home_feed_sections(&self) -> Result<Vec<HomeSection>, String> {
        if let Some(cached) = self.home_feed_cache.get("home") {
            return Ok(cached);
        }

        let mut rx_opt = None;
        {
            let mut guard = self
                .inflight_home
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.as_ref() {
                rx_opt = Some(tx.subscribe());
            } else {
                let (tx, _) = broadcast::channel(1);
                *guard = Some(tx);
            }
        }
        if let Some(mut rx) = rx_opt {
            return rx
                .recv()
                .await
                .map_err(|_| "Home feed waiter dropped".to_string())?;
        }

        let guard = InflightOptGuard {
            slot: &self.inflight_home,
            done: false,
        };
        let res = self.fetch_home_feed_uncached().await;
        guard.complete(&res);
        res
    }

    async fn fetch_home_feed_uncached(&self) -> Result<Vec<HomeSection>, String> {
        let json = self
            .post_innertube(true, "/browse", json!({ "browseId": "FEmusic_home" }))
            .await?;

        let mut sections = Vec::new();
        if let Some(sec_list) = json
            .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(|v| v.as_array())
        {
            for sec in sec_list {
                let Some(carousel) = sec.get("musicCarouselShelfRenderer") else {
                    continue;
                };
                let title = extract_text(
                    carousel.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"),
                );
                let mut tracks = Vec::new();
                let mut playlists = Vec::new();
                let mut seen_t = HashSet::new();
                let mut seen_p = HashSet::new();

                if let Some(items) = carousel.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(track) = normalize_track(item, "song") {
                            if seen_t.insert(track.id.clone()) {
                                tracks.push(track);
                            }
                            continue;
                        }
                        if let Some(pl) = normalize_playlist_item(item) {
                            if seen_p.insert(pl.id.clone()) {
                                playlists.push(pl);
                            }
                        }
                    }
                }

                if !tracks.is_empty() || !playlists.is_empty() {
                    sections.push(HomeSection {
                        title: if title.is_empty() {
                            "Recommended for You".to_string()
                        } else {
                            title
                        },
                        tracks,
                        playlists,
                    });
                }
            }
        }

        if !sections.is_empty() {
            self.home_feed_cache.set("home".to_string(), sections.clone());
        }
        Ok(sections)
    }

    async fn get_playlist_tracks(&self, playlist_id: &str, limit: usize) -> Vec<Track> {
        let clean = playlist_id.trim();
        if clean.is_empty() {
            return vec![];
        }
        let cache_key = clean.strip_prefix("VL").unwrap_or(clean).to_string();
        if let Some(cached) = self.playlist_tracks_cache.get(&cache_key) {
            return cached.into_iter().take(limit).collect();
        }

        let browse_id = if clean.starts_with("VL") {
            clean.to_string()
        } else {
            format!("VL{clean}")
        };
        let Ok(page) = self
            .post_innertube(true, "/browse", json!({ "browseId": browse_id }))
            .await
        else {
            return vec![];
        };

        let shelf = page
            .pointer("/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicPlaylistShelfRenderer")
            .or_else(|| page.pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicPlaylistShelfRenderer"))
            .or_else(|| find_first_key(&page, "musicPlaylistShelfRenderer"))
            .or_else(|| find_first_key(&page, "musicShelfRenderer"));

        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        if let Some(items) = shelf.and_then(|s| s.get("contents")).and_then(|v| v.as_array()) {
            for item in items {
                if let Some(t) = normalize_track(item, "song") {
                    if seen.insert(t.id.clone()) {
                        tracks.push(t);
                        if tracks.len() >= 25 {
                            break;
                        }
                    }
                }
            }
        }

        if !tracks.is_empty() {
            self.playlist_tracks_cache.set(cache_key, tracks.clone());
        }
        tracks.into_iter().take(limit).collect()
    }

    async fn get_charts_snapshot(&self) -> ChartsSnapshot {
        if let Some(cached) = self.charts_cache.get("charts") {
            return cached;
        }

        let mut rx_opt = None;
        {
            let mut guard = self
                .inflight_charts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.as_ref() {
                rx_opt = Some(tx.subscribe());
            } else {
                let (tx, _) = broadcast::channel(1);
                *guard = Some(tx);
            }
        }
        if let Some(mut rx) = rx_opt {
            if let Ok(Ok(snap)) = rx.recv().await {
                return snap;
            }
        }

        let guard = InflightOptGuard {
            slot: &self.inflight_charts,
            done: false,
        };
        let snap = self.fetch_charts_uncached().await;
        guard.complete(&Ok(snap.clone()));
        snap
    }

    async fn fetch_charts_uncached(&self) -> ChartsSnapshot {
        let mut song_tracks = Vec::new();
        let mut fallback_tracks = Vec::new();
        let mut top_artists = Vec::new();
        let mut seen_tracks = HashSet::new();
        let mut seen_artists = HashSet::new();

        if let Ok(json) = self
            .post_innertube(true, "/browse", json!({ "browseId": "FEmusic_charts" }))
            .await
        {
            let sections = json
                .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
                .or_else(|| json.pointer("/contents/sectionListRenderer/contents"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            for sec in &sections {
                let shelf_opt = sec
                    .get("musicCarouselShelfRenderer")
                    .or_else(|| sec.get("musicShelfRenderer"));
                let Some(shelf) = shelf_opt else {
                    continue;
                };
                let title = extract_text(
                    shelf
                        .pointer("/header/musicCarouselShelfBasicHeaderRenderer/title")
                        .or_else(|| shelf.get("title")),
                )
                .to_lowercase();

                let is_artist_sec = title.contains("artist") || title.contains("nghệ sĩ");
                let is_primary_songs = title.contains("song")
                    || title.contains("trending")
                    || title.contains("hit")
                    || title.contains("bài hát")
                    || title.contains("thịnh hành");

                if let Some(items) = shelf.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if is_artist_sec {
                            if let Some(ar) = normalize_artist_item(item) {
                                let key = ar.name.to_lowercase();
                                if seen_artists.insert(key) {
                                    top_artists.push(ar);
                                }
                            }
                            continue;
                        }
                        if let Some(ar) = normalize_artist_item(item) {
                            let key = ar.name.to_lowercase();
                            if seen_artists.insert(key) {
                                top_artists.push(ar);
                            }
                            continue;
                        }
                        if let Some(t) = normalize_track(item, "song") {
                            if seen_tracks.insert(t.id.clone()) {
                                if is_primary_songs {
                                    song_tracks.push(t);
                                } else {
                                    fallback_tracks.push(t);
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut hit_tracks = song_tracks;
        for t in fallback_tracks {
            hit_tracks.push(t);
        }

        if hit_tracks.len() < 10 {
            if let Ok(explore_tracks) = self.get_explore_feed().await {
                for t in explore_tracks {
                    if seen_tracks.insert(t.id.clone()) {
                        hit_tracks.push(t);
                    }
                }
            }
        }

        if hit_tracks.is_empty() {
            if let Ok((found, _)) = self
                .ytmusic_search_shelf("Today's Biggest Hits", PARAM_MUSIC_SONG, "song")
                .await
            {
                for t in found {
                    if seen_tracks.insert(t.id.clone()) {
                        hit_tracks.push(t);
                    }
                }
            }
        }

        hit_tracks.truncate(20);
        top_artists.truncate(12);
        let snap = ChartsSnapshot {
            hit_tracks,
            top_artists,
        };
        if !snap.hit_tracks.is_empty() {
            self.charts_cache.set("charts".to_string(), snap.clone());
        }
        snap
    }

    pub async fn get_topic_tracks(
        &self,
        topic_id: &str,
        custom_query: &str,
        cursor: &str,
        skipped_ids: &[String],
    ) -> Result<TopicPageResult, String> {
        if !cursor.is_empty() {
            let Some(mut session) = self.topic_session_cache.get(cursor) else {
                return Ok(TopicPageResult {
                    id: topic_id.to_string(),
                    tracks: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            };
            return self.continue_topic_session(&mut session).await;
        }

        let (cache_key, search_query) = resolve_topic_query(topic_id, custom_query);
        if search_query.is_empty() {
            return Ok(TopicPageResult {
                id: topic_id.to_string(),
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        }

        let skipped_set: HashSet<&str> = skipped_ids.iter().map(|s| s.as_str()).collect();
        let allow_long = matches!(cache_key.as_str(), "lofi" | "jazz");

        let (raw_tracks, search_cursor) = if let Some(cached) = self.topic_cache.get(&cache_key) {
            cached
        } else {
            let mut rx_opt = None;
            {
                let mut guard = self
                    .inflight_topic
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(tx) = guard.get(&cache_key) {
                    rx_opt = Some(tx.subscribe());
                } else {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(cache_key.clone(), tx);
                }
            }
            if let Some(mut rx) = rx_opt {
                rx.recv()
                    .await
                    .map_err(|_| "Topic waiter dropped".to_string())??
            } else {
                let guard = InflightMapGuard {
                    map: &self.inflight_topic,
                    key: cache_key.clone(),
                    done: false,
                };
                let res = async {
                    let search_res = self.search_music(&search_query, "songs", "").await?;
                    let mut cleaned: Vec<Track> = search_res
                        .tracks
                        .into_iter()
                        .filter(|t| is_clean_music_track(t, allow_long))
                        .collect();
                    // Re-rank by topic script/artist match so J-Pop stays J-Pop, K-Pop stays K-Pop
                    cleaned.sort_by(|a, b| {
                        let sa = score_track_for_topic(a, &cache_key, &search_query);
                        let sb = score_track_for_topic(b, &cache_key, &search_query);
                        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    if !cleaned.is_empty() {
                        self.topic_cache
                            .set(cache_key.clone(), (cleaned.clone(), search_res.next_cursor.clone()));
                    }
                    Ok::<(Vec<Track>, Option<String>), String>((cleaned, search_res.next_cursor))
                }
                .await;
                guard.complete(&res);
                res?
            }
        };

        let (page_tracks, remaining) = partition_topic_tracks(raw_tracks, &skipped_set, 12);
        let seen_ids: HashSet<String> = page_tracks.iter().map(|t| t.id.clone()).collect();
        let has_more = !remaining.is_empty() || search_cursor.is_some();
        let next_cursor = if has_more {
            let cur = create_cursor_id("tp");
            self.topic_session_cache.set(
                cur.clone(),
                TopicSession {
                    topic_id: cache_key.clone(),
                    search_query,
                    search_cursor,
                    buffered: remaining,
                    seen_ids,
                    skipped_ids: skipped_ids.iter().cloned().collect(),
                    page: 1,
                },
            );
            Some(cur)
        } else {
            None
        };

        Ok(TopicPageResult {
            id: topic_id.to_string(),
            tracks: page_tracks,
            next_cursor,
            has_more,
        })
    }

    async fn continue_topic_session(&self, session: &mut TopicSession) -> Result<TopicPageResult, String> {
        if session.page >= 12 {
            return Ok(TopicPageResult {
                id: session.topic_id.clone(),
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        }
        session.page += 1;
        let allow_long = matches!(session.topic_id.as_str(), "lofi" | "jazz");

        let mut batch = Vec::new();
        let mut leftover = Vec::new();
        for t in std::mem::take(&mut session.buffered) {
            if session.skipped_ids.contains(&t.id) || !session.seen_ids.insert(t.id.clone()) {
                continue;
            }
            if batch.len() < 12 {
                batch.push(t);
            } else {
                leftover.push(t);
            }
        }
        session.buffered = leftover;

        if batch.len() < 10 {
            if let Some(scur) = session.search_cursor.take() {
                if let Ok(res) = self.search_music("", "songs", &scur).await {
                    session.search_cursor = res.next_cursor;
                    let mut fetched: Vec<Track> = res
                        .tracks
                        .into_iter()
                        .filter(|t| {
                            is_clean_music_track(t, allow_long)
                                && !session.skipped_ids.contains(&t.id)
                                && session.seen_ids.insert(t.id.clone())
                        })
                        .collect();
                    fetched.sort_by(|a, b| {
                        let sa = score_track_for_topic(a, &session.topic_id, &session.search_query);
                        let sb = score_track_for_topic(b, &session.topic_id, &session.search_query);
                        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    for t in fetched {
                        if batch.len() < 12 {
                            batch.push(t);
                        } else {
                            session.buffered.push(t);
                        }
                    }
                }
            }
        }

        let has_more =
            !batch.is_empty() && session.page < 12 && (!session.buffered.is_empty() || session.search_cursor.is_some());
        let next_cursor = if has_more {
            let cur = create_cursor_id("tp");
            self.topic_session_cache.set(cur.clone(), session.clone());
            Some(cur)
        } else {
            None
        };

        Ok(TopicPageResult {
            id: session.topic_id.clone(),
            tracks: batch,
            next_cursor,
            has_more,
        })
    }

    pub async fn continue_todays_hits(&self, cursor: &str) -> Result<SearchResult, String> {
        let Some(mut session) = self.hits_session_cache.get(cursor) else {
            return Ok(SearchResult {
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        };
        if session.page >= 12 {
            return Ok(SearchResult {
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        }
        session.page += 1;

        let mut batch = Vec::new();
        let mut leftover = Vec::new();
        for t in std::mem::take(&mut session.buffered) {
            if session.skipped_ids.contains(&t.id) || !session.seen_ids.insert(t.id.clone()) {
                continue;
            }
            if batch.len() < 12 {
                batch.push(t);
            } else {
                leftover.push(t);
            }
        }
        session.buffered = leftover;

        while batch.len() < 10 {
            let Some(scur) = session.search_cursors.pop_front() else {
                break;
            };
            if let Ok(res) = self.search_music("", "songs", &scur).await {
                if let Some(next_scur) = res.next_cursor {
                    session.search_cursors.push_back(next_scur);
                }
                for t in res.tracks {
                    if is_clean_music_track(&t, false)
                        && !session.skipped_ids.contains(&t.id)
                        && session.seen_ids.insert(t.id.clone())
                    {
                        if batch.len() < 12 {
                            batch.push(t);
                        } else {
                            session.buffered.push(t);
                        }
                    }
                }
            }
        }

        let has_more = !batch.is_empty()
            && session.page < 12
            && (!session.buffered.is_empty() || !session.search_cursors.is_empty());
        let next_cursor = if has_more {
            let cur = create_cursor_id("ht");
            self.hits_session_cache.set(cur.clone(), session);
            Some(cur)
        } else {
            None
        };

        Ok(SearchResult {
            tracks: batch,
            next_cursor,
            has_more,
        })
    }

    pub async fn continue_artists_for_you(&self, cursor: &str) -> Result<ArtistPageResult, String> {
        let Some(mut session) = self.artist_recs_session_cache.get(cursor) else {
            return Ok(ArtistPageResult {
                artists: vec![],
                next_cursor: None,
                has_more: false,
            });
        };

        let take_n = session.remaining.len().min(8);
        let batch_cands: Vec<ArtistCandidate> = session.remaining.drain(..take_n).collect();
        let resolved = self.resolve_artist_candidates(batch_cands).await;

        let mut artists = Vec::new();
        for card in resolved {
            let key = card.name.to_lowercase();
            if !card.name.is_empty() && session.seen_names.insert(key) {
                artists.push(card);
            }
        }

        let has_more = !session.remaining.is_empty() && !artists.is_empty();
        let next_cursor = if has_more {
            let cur = create_cursor_id("ar");
            self.artist_recs_session_cache.set(cur.clone(), session);
            Some(cur)
        } else {
            None
        };

        Ok(ArtistPageResult {
            artists,
            next_cursor,
            has_more,
        })
    }

    async fn resolve_artist_candidates(&self, candidates: Vec<ArtistCandidate>) -> Vec<ArtistCard> {
        futures::future::join_all(candidates.into_iter().map(|cand| async move {
            if !cand.id.is_empty() && !cand.subscribers.is_empty() && !cand.thumb.is_empty() {
                return ArtistCard {
                    id: cand.id,
                    name: cand.name,
                    thumbnail: cand.thumb,
                    subscribers: cand.subscribers,
                };
            }
            self.get_artist_summary_fast(&cand.id, &cand.name, &cand.thumb)
                .await
        }))
        .await
    }

    async fn get_artist_summary_fast(
        &self,
        artist_id: &str,
        name: &str,
        fallback_thumb: &str,
    ) -> ArtistCard {
        let clean_id = artist_id.trim();
        let clean_name = name.trim();
        let cache_key = if is_valid_artist_id(clean_id) {
            clean_id.to_string()
        } else {
            format!("n:{}", clean_name.to_lowercase())
        };

        if let Some(cached) = self.artist_summary_cache.get(&cache_key) {
            return cached;
        }

        let artist_cache_key = format!("{clean_id}:{}", clean_name.to_lowercase());
        if let Some(cached_profile) = self.artist_cache.get(&artist_cache_key) {
            let card = ArtistCard {
                id: cached_profile.artist.id,
                name: cached_profile.artist.name,
                thumbnail: if cached_profile.artist.thumbnail.is_empty() {
                    fallback_thumb.to_string()
                } else {
                    cached_profile.artist.thumbnail
                },
                subscribers: cached_profile.artist.subscribers,
            };
            self.artist_summary_cache.set(cache_key, card.clone());
            return card;
        }

        let fetch_fut = async {
            if is_valid_artist_id(clean_id) {
                if let Ok(page) = self
                    .post_innertube(true, "/browse", json!({ "browseId": clean_id }))
                    .await
                {
                    let info = parse_artist_header_info(&page, clean_id, clean_name);
                    if !info.name.is_empty() {
                        return Some(ArtistCard {
                            id: info.id,
                            name: info.name,
                            thumbnail: if info.thumbnail.is_empty() {
                                fallback_thumb.to_string()
                            } else {
                                info.thumbnail
                            },
                            subscribers: info.subscribers,
                        });
                    }
                }
            } else if !clean_name.is_empty() {
                if let Ok(json) = self
                    .post_innertube(
                        true,
                        "/search",
                        json!({ "query": clean_name, "params": PARAM_MUSIC_ARTIST }),
                    )
                    .await
                {
                    if let Some(mut card) = find_first_artist_card(&json) {
                        if card.thumbnail.is_empty() {
                            card.thumbnail = fallback_thumb.to_string();
                        }
                        return Some(card);
                    }
                }
            }
            None
        };

        if let Ok(Some(card)) = tokio::time::timeout(Duration::from_millis(2200), fetch_fut).await {
            self.artist_summary_cache.set(cache_key, card.clone());
            return card;
        }

        ArtistCard {
            id: if is_valid_artist_id(clean_id) {
                clean_id.to_string()
            } else {
                String::new()
            },
            name: clean_name.to_string(),
            thumbnail: fallback_thumb.to_string(),
            subscribers: String::new(),
        }
    }

    async fn build_artists_for_you(
        &self,
        seed_ctx: &ArtistSeedContext<'_>,
        seed_results: &[(Vec<Track>, Vec<Track>)],
        charts: &ChartsSnapshot,
        todays_hits: &[Track],
    ) -> (Vec<ArtistCard>, Option<String>, bool) {
        let mut followed_ids: HashSet<String> = HashSet::new();
        let mut followed_names: HashSet<String> = HashSet::new();
        for a in seed_ctx.followed_artists {
            if let Some(id) = a.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                followed_ids.insert(id.to_string());
            }
            if let Some(name) = a.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                followed_names.insert(name.to_lowercase());
            }
        }

        let mut map: HashMap<String, ArtistCandidate> = HashMap::new();
        let mut upsert = |id: &str, name: &str, thumb: &str, subs: &str, weight: f64| {
            let clean_name = name.trim();
            if !is_valid_artist_name(clean_name) {
                return;
            }
            let clean_id = id.trim();
            let valid_id = if is_valid_artist_id(clean_id) {
                clean_id
            } else {
                ""
            };
            let key = clean_name.to_lowercase();
            let is_fol = (!valid_id.is_empty() && followed_ids.contains(valid_id))
                || followed_names.contains(&key);

            map.entry(key)
                .and_modify(|c| {
                    c.score += weight;
                    if c.id.is_empty() && !valid_id.is_empty() {
                        c.id = valid_id.to_string();
                    }
                    if c.thumb.is_empty() && !thumb.is_empty() {
                        c.thumb = thumb.to_string();
                    }
                    if c.subscribers.is_empty() && !subs.is_empty() {
                        c.subscribers = subs.to_string();
                    }
                })
                .or_insert(ArtistCandidate {
                    id: valid_id.to_string(),
                    name: clean_name.to_string(),
                    thumb: thumb.to_string(),
                    subscribers: subs.to_string(),
                    score: weight,
                    is_followed: is_fol,
                });
        };

        // 1. User's loved & replayed artists
        for t in seed_ctx.likes {
            if let Some(a) = &t.artist {
                for tok in split_artist_names(a) {
                    upsert("", tok, "", "", 2.4);
                }
            }
        }
        for t in seed_ctx.history.iter().take(30) {
            if let Some(a) = &t.artist {
                let count_boost = (t.play_count.unwrap_or(1).clamp(1, 16) as f64).sqrt();
                for tok in split_artist_names(a) {
                    upsert("", tok, "", "", 1.4 * count_boost);
                }
            }
        }

        // 2. Similar / discovered artists from up_next & related tracks (carry real IDs & thumbs!)
        for (up, rel) in seed_results {
            for t in up.iter().chain(rel.iter()) {
                if seed_ctx.skipped_set.contains(t.id.as_str()) {
                    continue;
                }
                let thumb = if t.high_res_thumbnail.is_empty() {
                    t.thumbnail.as_str()
                } else {
                    t.high_res_thumbnail.as_str()
                };
                if !t.artist_details.is_empty() {
                    for d in t.artist_details.iter().take(2) {
                        upsert(&d.id, &d.name, thumb, "", 2.6);
                    }
                } else {
                    upsert(&t.artist_id, &t.artist, thumb, "", 2.6);
                }
            }
        }

        // 3. Top charts & Today's Hits fallback / blend
        for (idx, ar) in charts.top_artists.iter().enumerate() {
            let bonus = (2.0 - (idx as f64) * 0.12).max(0.5);
            upsert(&ar.id, &ar.name, &ar.thumbnail, &ar.subscribers, bonus);
        }
        for t in todays_hits.iter().take(12) {
            let thumb = if t.high_res_thumbnail.is_empty() {
                t.thumbnail.as_str()
            } else {
                t.high_res_thumbnail.as_str()
            };
            if let Some(d) = t.artist_details.first() {
                upsert(&d.id, &d.name, thumb, "", 1.1);
            } else {
                upsert(&t.artist_id, &t.artist, thumb, "", 1.1);
            }
        }

        let mut ranked: Vec<ArtistCandidate> = map.into_values().collect();
        ranked.sort_by(|a, b| {
            let sa = if a.is_followed { a.score * 0.35 } else { a.score };
            let sb = if b.is_followed { b.score * 0.35 } else { b.score };
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked.truncate(24);

        let split_at = ranked.len().min(8);
        let remaining: Vec<ArtistCandidate> = ranked.split_off(split_at);
        let resolved = self.resolve_artist_candidates(ranked).await;

        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for card in resolved {
            let key = card.name.to_lowercase();
            if !card.name.is_empty() && seen.insert(key) {
                deduped.push(card);
            }
        }

        let has_more = !remaining.is_empty();
        let next_cursor = if has_more {
            let cur = create_cursor_id("ar");
            self.artist_recs_session_cache.set(
                cur.clone(),
                ArtistRecsSession {
                    remaining,
                    seen_names: seen,
                },
            );
            Some(cur)
        } else {
            None
        };

        (deduped, next_cursor, has_more)
    }

    pub async fn get_smart_recommendations(
        &self,
        history: &[SeedTrackInput],
        likes: &[SeedTrackInput],
        followed_artists: &[SeedArtistInput],
        vibes: &[String],
        custom_topics: &[String],
        hidden_topics: &[String],
        skipped_ids: &[String],
        limit: usize,
    ) -> RecommendationsResult {
        let skipped_set: HashSet<&str> = skipped_ids.iter().map(|s| s.as_str()).collect();
        let recent_ids: HashSet<&str> = history
            .iter()
            .take(6)
            .filter_map(|t| t.id.as_deref())
            .collect();
        let like_ids: HashSet<&str> = likes.iter().filter_map(|t| t.id.as_deref()).collect();

        let mut artist_score: HashMap<String, f64> = HashMap::new();
        for a in followed_artists {
            if let Some(name) = &a.name {
                let key = name.trim().to_lowercase();
                if !key.is_empty() {
                    *artist_score.entry(key).or_insert(0.0) += 4.0;
                }
            }
        }
        for t in likes {
            if let Some(a) = &t.artist {
                let key = a.to_lowercase();
                if !key.is_empty() {
                    *artist_score.entry(key).or_insert(0.0) += 3.0;
                }
            }
        }
        for t in history.iter().take(25) {
            if let Some(a) = &t.artist {
                let key = a.to_lowercase();
                if !key.is_empty() {
                    let count_boost = (t.play_count.unwrap_or(1).clamp(1, 16) as f64).sqrt();
                    *artist_score.entry(key).or_insert(0.0) += 1.5 * count_boost;
                }
            }
        }

        let mut seeds: Vec<String> = Vec::new();
        let mut seed_artists: HashSet<String> = HashSet::new();
        for t in likes.iter().take(6).chain(history.iter().take(12)) {
            let Some(id) = t.id.as_deref() else {
                continue;
            };
            if id.is_empty() || skipped_set.contains(id) {
                continue;
            }
            if seeds.iter().any(|s| s == id) {
                continue;
            }
            let artist_key = t.artist.as_deref().unwrap_or("").to_lowercase();
            if seed_artists.contains(&artist_key) && seeds.len() < 3 {
                continue;
            }
            seed_artists.insert(artist_key);
            seeds.push(id.to_string());
            if seeds.len() >= 3 {
                break;
            }
        }

        let mut topics = detect_user_topics(
            history,
            likes,
            followed_artists,
            vibes,
            custom_topics,
            hidden_topics,
        );
        let top_topic_id = topics.first().map(|t| t.id.clone()).unwrap_or_default();
        let top_topic_query = topics.first().map(|t| t.query.clone()).unwrap_or_default();

        // Build up to 2 taste-aligned Today's Hits search queries
        let has_taste = !history.is_empty() || !likes.is_empty() || !followed_artists.is_empty();
        let hit_queries: Vec<(String, String)> = if has_taste {
            topics
                .iter()
                .take(2)
                .map(|tp| (tp.id.clone(), format!("{} top hits", tp.label)))
                .collect()
        } else {
            vec![("pop".to_string(), "Today's Biggest Hits".to_string())]
        };

        let home_fut = self.get_home_feed_sections();
        let charts_fut = self.get_charts_snapshot();
        let topic_fut = async {
            if top_topic_id.is_empty() {
                None
            } else {
                self.get_topic_tracks(&top_topic_id, &top_topic_query, "", skipped_ids)
                    .await
                    .ok()
            }
        };
        let hits_futs = futures::future::join_all(hit_queries.iter().map(|(tid, q)| async move {
            let res = self.search_music(q, "songs", "").await.ok();
            (tid.clone(), q.clone(), res)
        }));
        let seed_futs = futures::future::join_all(seeds.iter().map(|seed_id| async move {
            let up = self
                .get_up_next_queue(seed_id, &[], skipped_ids, 15)
                .await
                .unwrap_or_default();
            let rel = self.related_cache.get(seed_id).unwrap_or_default();
            (up, rel)
        }));

        let (home_res, charts, top_topic_page, hit_search_results, seed_results) =
            tokio::join!(home_fut, charts_fut, topic_fut, hits_futs, seed_futs);
        let home_sections = home_res.unwrap_or_default();

        if let (Some(first_topic), Some(page)) = (topics.first_mut(), top_topic_page) {
            first_topic.tracks = page.tracks;
            first_topic.next_cursor = page.next_cursor;
            first_topic.has_more = page.has_more;
        }

        // Build personalized Today's Hits matching user's music taste (clean songs, no mashup/mix spam)
        let mut hit_candidates: HashMap<String, (Track, f64)> = HashMap::new();
        let mut hits_search_cursors: VecDeque<String> = VecDeque::new();
        let mut push_hit_cand = |track: Track, base_weight: f64| {
            if skipped_set.contains(track.id.as_str()) || !is_clean_music_track(&track, false) {
                return;
            }
            hit_candidates
                .entry(track.id.clone())
                .and_modify(|e| e.1 += base_weight)
                .or_insert((track, base_weight));
        };

        for (q_idx, (tid, q_label, res_opt)) in hit_search_results.into_iter().enumerate() {
            let base = if q_idx == 0 { 6.5 } else { 4.8 };
            if let Some(res) = res_opt {
                if let Some(cur) = res.next_cursor {
                    hits_search_cursors.push_back(cur);
                }
                for (pos, t) in res.tracks.into_iter().enumerate() {
                    let topic_bonus = score_track_for_topic(&t, &tid, &q_label).max(0.0) * 0.4;
                    let rank_decay = (2.0 - (pos as f64) * 0.12).max(0.2);
                    push_hit_cand(t, base + rank_decay + topic_bonus);
                }
            }
        }

        let hits_pl_id = home_sections
            .iter()
            .flat_map(|sec| sec.playlists.iter())
            .find(|pl| {
                let lower = pl.title.to_lowercase();
                (lower.contains("today") && lower.contains("hit"))
                    || lower.contains("biggest hits")
            })
            .map(|pl| pl.id.clone());

        if let Some(pl_id) = hits_pl_id {
            if let Ok(pl_tracks) =
                tokio::time::timeout(Duration::from_millis(1800), self.get_playlist_tracks(&pl_id, 15))
                    .await
            {
                let pl_weight = if has_taste { 2.5 } else { 5.0 };
                for (pos, t) in pl_tracks.into_iter().enumerate() {
                    push_hit_cand(t, pl_weight + (1.5 - (pos as f64) * 0.08).max(0.2));
                }
            }
        }

        let top_topic_ids: Vec<&str> = topics.iter().take(3).map(|t| t.id.as_str()).collect();
        for (pos, t) in charts.hit_tracks.iter().enumerate() {
            let mut chart_weight = if t.kind == "song" { 2.4 } else { 0.4 };
            if has_taste {
                let matches_taste = top_topic_ids
                    .iter()
                    .any(|tid| score_track_for_topic(t, tid, "") > 1.5)
                    || artist_score
                        .get(&t.artist.to_lowercase())
                        .copied()
                        .unwrap_or(0.0)
                        > 0.0;
                if matches_taste {
                    chart_weight += 3.5;
                } else {
                    // Demote untargeted regional noise below taste-aligned hits
                    chart_weight -= 3.5;
                }
            }
            push_hit_cand(t.clone(), chart_weight + (1.4 - (pos as f64) * 0.08).max(0.0));
        }

        let mut ranked_hits: Vec<(Track, f64)> = hit_candidates
            .into_values()
            .map(|(t, mut score)| {
                let a_key = t.artist.to_lowercase();
                score += artist_score.get(&a_key).copied().unwrap_or(0.0).min(4.5);
                if t.kind == "song" {
                    score += 1.5;
                }
                if recent_ids.contains(t.id.as_str()) {
                    score -= 3.0;
                }
                (t, score)
            })
            .collect();
        ranked_hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut todays_hits = Vec::new();
        let mut buffered_hits = Vec::new();
        let mut hit_artist_counts: HashMap<String, usize> = HashMap::new();
        let mut seen_hits = HashSet::new();
        for (t, _) in ranked_hits {
            if !seen_hits.insert(t.id.clone()) {
                continue;
            }
            let a_key = t.artist.to_lowercase();
            let cnt = hit_artist_counts.entry(a_key).or_insert(0);
            if todays_hits.len() < 12 && *cnt < 2 {
                *cnt += 1;
                todays_hits.push(t);
            } else {
                buffered_hits.push(t);
            }
        }

        let hits_seen_ids: HashSet<String> = todays_hits.iter().map(|t| t.id.clone()).collect();
        let todays_hits_has_more = !buffered_hits.is_empty() || !hits_search_cursors.is_empty();
        let todays_hits_cursor = if todays_hits_has_more {
            let cur = create_cursor_id("ht");
            self.hits_session_cache.set(
                cur.clone(),
                HitsSession {
                    buffered: buffered_hits,
                    search_cursors: hits_search_cursors,
                    seen_ids: hits_seen_ids,
                    skipped_ids: skipped_ids.iter().cloned().collect(),
                    page: 1,
                },
            );
            Some(cur)
        } else {
            None
        };

        let (artists_for_you, artists_cursor, artists_has_more) = self
            .build_artists_for_you(
                &ArtistSeedContext {
                    history,
                    likes,
                    followed_artists,
                    skipped_set: &skipped_set,
                },
                &seed_results,
                &charts,
                &todays_hits,
            )
            .await;

        let mut candidates: HashMap<String, (Track, f64)> = HashMap::new();
        let mut add_candidate = |track: Track, weight: f64| {
            if skipped_set.contains(track.id.as_str()) {
                return;
            }
            candidates
                .entry(track.id.clone())
                .and_modify(|e| e.1 += weight)
                .or_insert((track, weight));
        };

        for (seed_idx, (up, rel)) in seed_results.into_iter().enumerate() {
            let seed_weight = if seed_idx == 0 { 5.0 } else { 3.5 };
            for (idx, t) in up.into_iter().enumerate() {
                add_candidate(t, seed_weight + (3.0 - (idx as f64) * 0.2).max(0.5));
            }
            for (idx, t) in rel.into_iter().enumerate() {
                add_candidate(t, seed_weight + (2.5 - (idx as f64) * 0.15).max(0.5));
            }
        }

        for sec in &home_sections {
            for (idx, t) in sec.tracks.iter().enumerate() {
                add_candidate(t.clone(), 2.5 + (2.0 - (idx as f64) * 0.1).max(0.2));
            }
        }

        let mut ranked: Vec<(Track, f64)> = candidates
            .into_values()
            .map(|(track, score)| {
                let mut total = score;
                let a_key = track.artist.to_lowercase();
                total += artist_score.get(&a_key).copied().unwrap_or(0.0).min(6.0);
                if recent_ids.contains(track.id.as_str()) {
                    total -= 6.0;
                }
                if like_ids.contains(track.id.as_str()) {
                    total -= 2.0;
                }
                (track, total)
            })
            .collect();

        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut final_tracks = Vec::new();
        let mut overflow_tracks = Vec::new();
        let mut artist_count: HashMap<String, usize> = HashMap::new();
        for (track, _) in ranked {
            let key = track.artist.to_lowercase();
            let count = artist_count.entry(key).or_insert(0);
            if *count >= 2 {
                overflow_tracks.push(track);
                continue;
            }
            *count += 1;
            final_tracks.push(track);
            if final_tracks.len() >= limit {
                break;
            }
        }
        if final_tracks.len() < limit {
            for track in overflow_tracks {
                final_tracks.push(track);
                if final_tracks.len() >= limit {
                    break;
                }
            }
        }

        RecommendationsResult {
            for_you: final_tracks,
            home_sections: home_sections.into_iter().take(4).collect(),
            todays_hits,
            todays_hits_cursor,
            todays_hits_has_more,
            topics,
            artists_for_you,
            artists_cursor,
            artists_has_more,
        }
    }

    pub async fn get_lyrics(&self, video_id: &str) -> LyricsResult {
        if let Some(cached) = self.lyrics_cache.get(video_id) {
            return cached.unwrap_or(LyricsResult {
                lyrics: None,
                source: None,
            });
        }

        let Ok(next_json) = self
            .post_innertube(
                true,
                "/next",
                json!({ "videoId": video_id, "isAudioOnly": true }),
            )
            .await
        else {
            return LyricsResult {
                lyrics: None,
                source: None,
            };
        };

        let Some(browse_id) =
            find_watch_tab_browse_id(&next_json, "MUSIC_PAGE_TYPE_TRACK_LYRICS")
        else {
            self.lyrics_cache
                .set_with_ttl(video_id.to_string(), None, Duration::from_secs(10 * 60));
            return LyricsResult {
                lyrics: None,
                source: None,
            };
        };

        let Ok(browse_json) = self
            .post_innertube(true, "/browse", json!({ "browseId": browse_id }))
            .await
        else {
            return LyricsResult {
                lyrics: None,
                source: None,
            };
        };

        if let Some(shelf) = find_first_key(&browse_json, "musicDescriptionShelfRenderer") {
            let lyrics_text = extract_text(shelf.get("description"));
            if !lyrics_text.is_empty() {
                let footer = extract_text(shelf.get("footer"));
                let clean_source = if footer.is_empty()
                    || footer.to_ascii_lowercase().contains("youtube")
                {
                    "Synced Lyrics".to_string()
                } else {
                    footer
                };
                let res = LyricsResult {
                    lyrics: Some(lyrics_text),
                    source: Some(clean_source),
                };
                self.lyrics_cache
                    .set(video_id.to_string(), Some(res.clone()));
                return res;
            }
        }

        self.lyrics_cache
            .set_with_ttl(video_id.to_string(), None, Duration::from_secs(10 * 60));
        LyricsResult {
            lyrics: None,
            source: None,
        }
    }

    pub async fn get_explore_feed(&self) -> Result<Vec<Track>, String> {
        if let Some(cached) = self.explore_cache.get("explore") {
            return Ok(cached);
        }

        let mut rx_opt = None;
        {
            let mut guard = self
                .inflight_explore
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.as_ref() {
                rx_opt = Some(tx.subscribe());
            } else {
                let (tx, _) = broadcast::channel(1);
                *guard = Some(tx);
            }
        }
        if let Some(mut rx) = rx_opt {
            return rx
                .recv()
                .await
                .map_err(|_| "Explore waiter dropped".to_string())?;
        }

        let guard = InflightOptGuard {
            slot: &self.inflight_explore,
            done: false,
        };
        let res = self.fetch_explore_uncached().await;
        guard.complete(&res);
        res
    }

    async fn fetch_explore_uncached(&self) -> Result<Vec<Track>, String> {
        let json = self
            .post_innertube(true, "/browse", json!({ "browseId": "FEmusic_explore" }))
            .await?;

        let sections = json
            .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let carousels: Vec<&Value> = sections
            .iter()
            .filter_map(|s| s.get("musicCarouselShelfRenderer"))
            .collect();

        let trending_sec = carousels
            .iter()
            .find(|c| {
                let t = extract_text(c.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"))
                    .to_lowercase();
                t.contains("trending") || t.contains("thịnh hành")
            })
            .or_else(|| carousels.get(1));

        let new_sec = carousels
            .iter()
            .find(|c| {
                let t = extract_text(c.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"))
                    .to_lowercase();
                t.contains("new music") || t.contains("mới")
            })
            .or_else(|| carousels.get(2));

        let mut trending = Vec::new();
        let mut seen = HashSet::new();

        for sec_opt in [trending_sec, new_sec] {
            if let Some(sec) = sec_opt {
                if let Some(items) = sec.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(t) = normalize_track(item, "song") {
                            if seen.insert(t.id.clone()) {
                                trending.push(t);
                            }
                        }
                    }
                }
            }
        }

        // Fallback: scan any carousel items if headers differed
        if trending.is_empty() {
            for sec in &carousels {
                if let Some(items) = sec.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        if let Some(t) = normalize_track(item, "song") {
                            if seen.insert(t.id.clone()) {
                                trending.push(t);
                            }
                        }
                    }
                }
            }
        }

        trending.truncate(24);
        if !trending.is_empty() {
            self.explore_cache.set("explore".to_string(), trending.clone());
        }
        Ok(trending)
    }

    pub async fn get_personalized_explore(
        &self,
        history: &[SeedTrackInput],
        likes: &[SeedTrackInput],
        vibes: &[String],
        skipped_ids: &[String],
        cursor: &str,
    ) -> Result<SearchResult, String> {
        if !cursor.is_empty() {
            let Some(session) = self.explore_session_cache.get(cursor) else {
                return Ok(SearchResult {
                    tracks: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            };
            return self.continue_explore_session(session).await;
        }

        let skipped_set: HashSet<String> = skipped_ids
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        let recent_ids: HashSet<String> = history
            .iter()
            .take(6)
            .filter_map(|t| t.id.as_ref())
            .filter(|id| !id.is_empty())
            .cloned()
            .collect();

        let mut artist_scores: HashMap<String, f64> = HashMap::new();
        let mut artist_display: HashMap<String, String> = HashMap::new();
        for t in likes {
            if let Some(a) = &t.artist {
                let clean = a.trim();
                let key = clean.to_lowercase();
                if !key.is_empty() && key != "unknown artist" {
                    *artist_scores.entry(key.clone()).or_insert(0.0) += 3.0;
                    artist_display
                        .entry(key)
                        .or_insert_with(|| clean.to_string());
                }
            }
        }
        for t in history.iter().take(25) {
            if let Some(a) = &t.artist {
                let clean = a.trim();
                let key = clean.to_lowercase();
                if !key.is_empty() && key != "unknown artist" {
                    *artist_scores.entry(key.clone()).or_insert(0.0) += 1.5;
                    artist_display
                        .entry(key)
                        .or_insert_with(|| clean.to_string());
                }
            }
        }

        let mut all_seeds: Vec<String> = Vec::new();
        let mut seed_artists: HashSet<String> = HashSet::new();
        for t in likes.iter().take(12).chain(history.iter().take(20)) {
            let Some(id) = t.id.as_deref() else {
                continue;
            };
            if id.is_empty() || skipped_set.contains(id) || all_seeds.iter().any(|s| s == id) {
                continue;
            }
            let artist_key = t.artist.as_deref().unwrap_or("").to_lowercase();
            if seed_artists.contains(&artist_key) && all_seeds.len() < 4 {
                continue;
            }
            seed_artists.insert(artist_key);
            all_seeds.push(id.to_string());
            if all_seeds.len() >= 10 {
                break;
            }
        }

        let mut ranked_artists: Vec<(String, f64)> = artist_scores
            .iter()
            .filter_map(|(k, &score)| artist_display.get(k).map(|disp| (disp.clone(), score)))
            .collect();
        ranked_artists.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut artist_queries: VecDeque<String> = VecDeque::new();
        let mut query_seen: HashSet<String> = HashSet::new();
        for (artist_name, _) in ranked_artists.into_iter().take(6) {
            if query_seen.insert(artist_name.to_lowercase()) {
                artist_queries.push_back(artist_name);
            }
        }
        for v in vibes.iter().take(8) {
            let clean = v.trim();
            if !clean.is_empty() && query_seen.insert(clean.to_lowercase()) {
                artist_queries.push_back(clean.to_string());
            }
        }

        let mut candidates: HashMap<String, (Track, f64)> = HashMap::new();
        let initial_seed_count = all_seeds.len().min(3);
        let initial_seeds: Vec<String> = all_seeds.iter().take(initial_seed_count).cloned().collect();
        let mut candidate_seeds: VecDeque<String> =
            all_seeds.into_iter().skip(initial_seed_count).collect();
        let mut search_cursor: Option<String> = None;

        if !initial_seeds.is_empty() {
            let skip_vec: Vec<String> = skipped_set.iter().cloned().collect();
            let seed_futs = futures::future::join_all(initial_seeds.iter().map(|seed_id| {
                let skip_ref = &skip_vec;
                async move {
                    let up = self
                        .get_up_next_queue(seed_id, &[], skip_ref, 18)
                        .await
                        .unwrap_or_default();
                    let rel = self.related_cache.get(seed_id).unwrap_or_default();
                    (up, rel)
                }
            }));
            let seed_results = seed_futs.await;
            for (seed_idx, (up, rel)) in seed_results.into_iter().enumerate() {
                let base_w = if seed_idx == 0 { 5.0 } else { 3.5 };
                for (idx, t) in up.into_iter().enumerate() {
                    if skipped_set.contains(&t.id) {
                        continue;
                    }
                    let w = base_w + (3.0 - (idx as f64) * 0.15).max(0.4);
                    candidates
                        .entry(t.id.clone())
                        .and_modify(|e| e.1 += w)
                        .or_insert((t, w));
                }
                for (idx, t) in rel.into_iter().enumerate() {
                    if skipped_set.contains(&t.id) {
                        continue;
                    }
                    let w = base_w + (2.5 - (idx as f64) * 0.12).max(0.4);
                    candidates
                        .entry(t.id.clone())
                        .and_modify(|e| e.1 += w)
                        .or_insert((t, w));
                }
            }
        }

        if candidates.len() < 16 {
            if let Some(q) = artist_queries.pop_front() {
                if let Ok(res) = self.search_music(&q, "songs", "").await {
                    search_cursor = res.next_cursor;
                    for (idx, t) in res.tracks.into_iter().enumerate() {
                        if skipped_set.contains(&t.id) {
                            continue;
                        }
                        let w = 2.8 + (2.0 - (idx as f64) * 0.1).max(0.2);
                        candidates
                            .entry(t.id.clone())
                            .and_modify(|e| e.1 += w)
                            .or_insert((t, w));
                    }
                }
            }
        }

        if candidates.is_empty() {
            if let Ok(feed) = self.get_explore_feed().await {
                for (idx, t) in feed.into_iter().enumerate() {
                    if !skipped_set.contains(&t.id) {
                        let w = 2.0 - (idx as f64) * 0.05;
                        candidates.entry(t.id.clone()).or_insert((t, w));
                    }
                }
            }
        }

        let mut ranked: Vec<(Track, f64)> = candidates
            .into_values()
            .map(|(track, score)| {
                let mut total = score;
                let a_key = track.artist.to_lowercase();
                total += artist_scores.get(&a_key).copied().unwrap_or(0.0).min(6.0);
                if recent_ids.contains(&track.id) {
                    total -= 5.0;
                }
                (track, total)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut batch = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut artist_count: HashMap<String, usize> = HashMap::new();
        for (track, _) in ranked {
            let key = track.artist.to_lowercase();
            let count = artist_count.entry(key).or_insert(0);
            if *count >= 3 {
                continue;
            }
            *count += 1;
            if seen_ids.insert(track.id.clone()) {
                if candidate_seeds.len() < 18 && !candidate_seeds.contains(&track.id) {
                    candidate_seeds.push_back(track.id.clone());
                }
                batch.push(track);
                if batch.len() >= 22 {
                    break;
                }
            }
        }

        let has_more = !batch.is_empty()
            && (!candidate_seeds.is_empty()
                || !artist_queries.is_empty()
                || search_cursor.is_some());
        let next_cursor = if has_more {
            let cur = create_cursor_id("e");
            self.explore_session_cache.set(
                cur.clone(),
                ExploreSession {
                    candidate_seeds,
                    artist_queries,
                    artist_scores,
                    skipped_ids: skipped_set,
                    seen_ids,
                    search_cursor,
                    page: 1,
                },
            );
            Some(cur)
        } else {
            None
        };

        Ok(SearchResult {
            tracks: batch,
            next_cursor,
            has_more,
        })
    }

    async fn continue_explore_session(
        &self,
        mut session: ExploreSession,
    ) -> Result<SearchResult, String> {
        if session.page >= 15 {
            return Ok(SearchResult {
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        }
        session.page += 1;

        let mut batch = Vec::new();
        let mut artist_count: HashMap<String, usize> = HashMap::new();
        let exclude_vec: Vec<String> = session.seen_ids.iter().take(70).cloned().collect();
        let skipped_vec: Vec<String> = session.skipped_ids.iter().take(50).cloned().collect();

        for _ in 0..3 {
            if batch.len() >= 18 {
                break;
            }
            let mut fetched: Vec<Track> = Vec::new();
            if let Some(seed_id) = session.candidate_seeds.pop_front() {
                if let Ok(up) = self
                    .get_up_next_queue(&seed_id, &exclude_vec, &skipped_vec, 22)
                    .await
                {
                    fetched.extend(up);
                }
                if let Some(rel) = self.related_cache.get(&seed_id) {
                    fetched.extend(rel);
                }
            } else if let Some(scur) = session.search_cursor.take() {
                if let Ok(res) = self.search_music("", "songs", &scur).await {
                    session.search_cursor = res.next_cursor;
                    fetched.extend(res.tracks);
                }
            } else if let Some(query) = session.artist_queries.pop_front() {
                if let Ok(res) = self.search_music(&query, "songs", "").await {
                    session.search_cursor = res.next_cursor;
                    fetched.extend(res.tracks);
                }
            } else {
                break;
            }

            fetched.sort_by(|a, b| {
                let sa = session
                    .artist_scores
                    .get(&a.artist.to_lowercase())
                    .copied()
                    .unwrap_or(0.0);
                let sb = session
                    .artist_scores
                    .get(&b.artist.to_lowercase())
                    .copied()
                    .unwrap_or(0.0);
                sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
            });

            for t in fetched {
                if session.skipped_ids.contains(&t.id) || session.seen_ids.contains(&t.id) {
                    continue;
                }
                let a_key = t.artist.to_lowercase();
                let cnt = artist_count.entry(a_key).or_insert(0);
                if *cnt >= 3 {
                    continue;
                }
                *cnt += 1;
                if session.seen_ids.insert(t.id.clone()) {
                    if session.candidate_seeds.len() < 24 && !session.candidate_seeds.contains(&t.id)
                    {
                        session.candidate_seeds.push_back(t.id.clone());
                    }
                    batch.push(t);
                    if batch.len() >= 20 {
                        break;
                    }
                }
            }
        }

        let has_more = !batch.is_empty()
            && session.page < 15
            && (!session.candidate_seeds.is_empty()
                || !session.artist_queries.is_empty()
                || session.search_cursor.is_some());
        let next_cursor = if has_more {
            let cur = create_cursor_id("e");
            self.explore_session_cache.set(cur.clone(), session);
            Some(cur)
        } else {
            None
        };

        Ok(SearchResult {
            tracks: batch,
            next_cursor,
            has_more,
        })
    }

    pub async fn search_fallback_candidates_raw(
        &self,
        original_id: &str,
        query: &str,
    ) -> Vec<Track> {
        let q = query.trim();
        if q.is_empty() {
            return vec![];
        }

        let (song_res, ytm_res, yt_res) = tokio::join!(
            self.ytmusic_search_shelf(q, PARAM_MUSIC_SONG, "song"),
            self.ytmusic_search_shelf(q, PARAM_MUSIC_VIDEO, "video"),
            self.ytweb_search_videos(q)
        );

        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(original_id.to_string());

        for res in [song_res, ytm_res, yt_res] {
            if let Ok((items, _)) = res {
                for t in items {
                    if seen.insert(t.id.clone()) {
                        candidates.push(t);
                    }
                }
            }
        }
        candidates
    }

    pub async fn find_fallback_candidates(
        &self,
        original_id: &str,
        hint: &TrackHint,
    ) -> Vec<Track> {
        let query = [hint.title.as_deref(), hint.artist.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut candidates = self.search_fallback_candidates_raw(original_id, &query).await;

        if let Some(target) = hint.duration_seconds.filter(|&d| d > 0) {
            candidates.sort_by_key(|t| {
                if t.duration_seconds == 0 {
                    9999
                } else {
                    t.duration_seconds.abs_diff(target)
                }
            });
        }

        candidates.truncate(5);
        candidates
    }

    pub async fn get_track_metadata(&self, video_id: &str) -> Option<TrackHint> {
        for use_ytmusic in [true, false] {
            if let Ok(json) = self
                .post_innertube(
                    use_ytmusic,
                    "/player",
                    json!({ "videoId": video_id, "racyCheckOk": true, "contentCheckOk": true }),
                )
                .await
            {
                if let Some(vd) = json.get("videoDetails") {
                    let title = vd.get("title").and_then(|v| v.as_str()).map(str::to_string);
                    let artist = vd.get("author").and_then(|v| v.as_str()).map(str::to_string);
                    let duration_seconds = vd
                        .get("lengthSeconds")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<u64>().ok());
                    if title.as_ref().is_some_and(|t| !t.is_empty()) {
                        return Some(TrackHint {
                            title,
                            artist,
                            duration_seconds,
                        });
                    }
                }
            }
        }
        None
    }

    pub async fn get_album_profile(&self, browse_id: &str) -> Result<AlbumProfileResult, String> {
        let clean_id = browse_id.trim();
        if !is_valid_album_id(clean_id) {
            return Err("Invalid album ID".to_string());
        }
        if let Some(cached) = self.album_cache.get(clean_id) {
            return Ok(cached);
        }

        let page = self
            .post_innertube(true, "/browse", json!({ "browseId": clean_id }))
            .await?;

        let hdr = page
            .pointer("/header/musicDetailHeaderRenderer")
            .or_else(|| page.pointer("/header/musicResponsiveHeaderRenderer"))
            .or_else(|| find_first_key(&page, "musicResponsiveHeaderRenderer"))
            .or_else(|| find_first_key(&page, "musicDetailHeaderRenderer"));

        let mut album_title = String::new();
        let mut album_artist = String::new();
        let mut album_sub = String::new();
        let mut album_thumb = String::new();

        if let Some(h) = hdr {
            album_title = extract_text(h.get("title"));
            album_sub = extract_text(h.get("subtitle"));
            album_artist = extract_text(
                h.get("straplineTextOne")
                    .or_else(|| h.get("subtitle")),
            );
            let (t1, t2) = extract_thumbnails(h, "");
            album_thumb = if t2.is_empty() { t1 } else { t2 };
        }

        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let shelf_contents = page
            .pointer("/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicShelfRenderer/contents")
            .or_else(|| page.pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicShelfRenderer/contents"))
            .or_else(|| find_first_key(&page, "musicShelfRenderer").and_then(|s| s.get("contents")))
            .and_then(|v| v.as_array());

        if let Some(items) = shelf_contents {
            for item in items {
                if let Some(mut track) = normalize_track(item, "song") {
                    if !seen.insert(track.id.clone()) {
                        continue;
                    }
                    if track.album.is_empty() && !album_title.is_empty() {
                        track.album = album_title.clone();
                    }
                    if (track.artist.is_empty() || track.artist == "Unknown Artist")
                        && !album_artist.is_empty()
                    {
                        track.artist = album_artist.clone();
                        track.artists = vec![album_artist.clone()];
                    }
                    if track.thumbnail.is_empty() && !album_thumb.is_empty() {
                        track.thumbnail = album_thumb.clone();
                        track.high_res_thumbnail = album_thumb.clone();
                    }
                    tracks.push(track);
                }
            }
        }

        if album_thumb.is_empty() {
            if let Some(first) = tracks.first() {
                album_thumb = if first.high_res_thumbnail.is_empty() {
                    first.thumbnail.clone()
                } else {
                    first.high_res_thumbnail.clone()
                };
            }
        }

        let result = AlbumProfileResult {
            album: AlbumInfo {
                id: clean_id.to_string(),
                title: if album_title.is_empty() {
                    "Album".to_string()
                } else {
                    album_title
                },
                artist: album_artist,
                subtitle: album_sub,
                thumbnail: album_thumb,
            },
            tracks,
        };

        if !result.tracks.is_empty() {
            self.album_cache.set(clean_id.to_string(), result.clone());
        }
        Ok(result)
    }

    pub fn mark_client_download_403(&self, client_used: &str) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        match client_used {
            "visionos" | "visionos_hls" => self.visionos_health.record_client_block(now_ms),
            "android_vr" => self.vr_health.record_client_block(now_ms),
            "ios" | "ios_hls" => self.ios_health.record_client_block(now_ms),
            "android" => self.android_health.record_client_block(now_ms),
            _ => {}
        }
    }

    /// Attempts ultra-fast (~180-350ms) pure-Rust audio extraction via Innertube `/player`.
    /// Prioritizes `VISIONOS` (full-range seekable AAC/Opus + HLS without ~900KB 403 gates),
    /// falling back cleanly to hedged `ANDROID_VR` / `IOS`, `ANDROID`, and `yt-dlp`.
    pub async fn try_fast_innertube_extract(
        &self,
        video_id: &str,
        preferred_codec: &str,
    ) -> Option<ExtractedMedia> {
        self.try_fast_innertube_extract_excluding(video_id, preferred_codec, &[])
            .await
    }

    pub async fn try_fast_innertube_extract_excluding(
        &self,
        video_id: &str,
        preferred_codec: &str,
        excluded_clients: &[&str],
    ) -> Option<ExtractedMedia> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let visionos_ok = !excluded_clients.contains(&"visionos")
            && !self.visionos_health.is_cooled_down(now_ms);
        if visionos_ok {
            self.ensure_warmed_up().await;
            if let Some(media) = self
                .try_visionos_player_client(video_id, preferred_codec, now_ms)
                .await
            {
                return Some(media);
            }
        }

        let vr_ok =
            !excluded_clients.contains(&"android_vr") && !self.vr_health.is_cooled_down(now_ms);
        let ios_ok = !excluded_clients.contains(&"ios") && !self.ios_health.is_cooled_down(now_ms);
        let android_ok =
            !excluded_clients.contains(&"android") && !self.android_health.is_cooled_down(now_ms);

        if vr_ok && ios_ok {
            let vr_fut =
                self.try_direct_player_client(video_id, preferred_codec, PlayerClientKind::AndroidVr, now_ms);
            tokio::pin!(vr_fut);

            match tokio::time::timeout(Duration::from_millis(500), &mut vr_fut).await {
                Ok(Some(media)) => return Some(media),
                Ok(None) => {
                    if let Some(media) = self.try_ios_player_client(video_id, preferred_codec, now_ms).await {
                        return Some(media);
                    }
                }
                Err(_) => {
                    let ios_fut = self.try_ios_player_client(video_id, preferred_codec, now_ms);
                    tokio::pin!(ios_fut);
                    let winner = tokio::select! {
                        vr_res = &mut vr_fut => {
                            if let Some(m) = vr_res { Some(m) } else { ios_fut.await }
                        }
                        ios_res = &mut ios_fut => {
                            if let Some(m) = ios_res { Some(m) } else { vr_fut.await }
                        }
                    };
                    if let Some(media) = winner {
                        return Some(media);
                    }
                }
            }
        } else if vr_ok {
            if let Some(media) = self
                .try_direct_player_client(video_id, preferred_codec, PlayerClientKind::AndroidVr, now_ms)
                .await
            {
                return Some(media);
            }
        } else if ios_ok {
            if let Some(media) = self.try_ios_player_client(video_id, preferred_codec, now_ms).await {
                return Some(media);
            }
        }

        if android_ok {
            if let Some(media) = self
                .try_direct_player_client(video_id, preferred_codec, PlayerClientKind::Android, now_ms)
                .await
            {
                return Some(media);
            }
        }

        None
    }

    async fn post_player_request(
        &self,
        client_kind: PlayerClientKind,
        video_id: &str,
        now_ms: u64,
    ) -> Option<Value> {
        let sess = self.session.read().await.clone();
        let (client_json, client_id, client_ver, ua, health, send_origin) = match client_kind {
            PlayerClientKind::VisionOs => (
                json!({
                    "hl": "en",
                    "gl": "US",
                    "visitorData": sess.visitor_data,
                    "clientName": "VISIONOS",
                    "clientVersion": "1.02",
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1",
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "userAgent": VISIONOS_UA
                }),
                "101",
                "1.02",
                VISIONOS_UA,
                &self.visionos_health,
                true,
            ),
            PlayerClientKind::AndroidVr => (
                json!({
                    "hl": "en",
                    "gl": "US",
                    "visitorData": sess.visitor_data,
                    "clientName": "ANDROID_VR",
                    "clientVersion": "1.62.27",
                    "deviceMake": "Oculus",
                    "deviceModel": "Quest 3",
                    "osName": "Android",
                    "osVersion": "12L",
                    "androidSdkVersion": 32,
                    "userAgent": ANDROID_VR_UA
                }),
                "28",
                "1.62.27",
                ANDROID_VR_UA,
                &self.vr_health,
                false,
            ),
            PlayerClientKind::Ios => (
                json!({
                    "hl": "en",
                    "gl": "US",
                    "visitorData": sess.visitor_data,
                    "clientName": "IOS",
                    "clientVersion": "20.10.4",
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.1",
                    "userAgent": IOS_UA
                }),
                "5",
                "20.10.4",
                IOS_UA,
                &self.ios_health,
                false,
            ),
            PlayerClientKind::Android => (
                json!({
                    "hl": "en",
                    "gl": "US",
                    "visitorData": sess.visitor_data,
                    "clientName": "ANDROID",
                    "clientVersion": "20.10.38",
                    "osName": "Android",
                    "osVersion": "14",
                    "androidSdkVersion": 34,
                    "userAgent": ANDROID_UA
                }),
                "3",
                "20.10.38",
                ANDROID_UA,
                &self.android_health,
                false,
            ),
        };

        let cpn: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(16)
            .map(char::from)
            .collect();
        let payload = json!({
            "videoId": video_id,
            "cpn": cpn,
            "racyCheckOk": true,
            "contentCheckOk": true,
            "context": { "client": client_json }
        });

        let mut req = self
            .http
            .post(format!("{YTWEB_API_BASE}/player?prettyPrint=false&alt=json"))
            .header("Content-Type", "application/json")
            .header("User-Agent", ua)
            .header("X-Youtube-Client-Name", client_id)
            .header("X-Youtube-Client-Version", client_ver)
            .header("X-Goog-Visitor-Id", &sess.visitor_data)
            .timeout(Duration::from_millis(1800))
            .json(&payload);
        if send_origin {
            req = req.header("Origin", "https://www.youtube.com");
        }
        let res = match req.send().await {
            Ok(r) => r,
            Err(_) => {
                health.record_client_block(now_ms);
                return None;
            }
        };

        if !res.status().is_success() {
            health.record_client_block(now_ms);
            return None;
        }

        let json: Value = res.json().await.ok()?;
        let status = json
            .pointer("/playabilityStatus/status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if status != "OK" {
            // Do not penalize client health for per-video restrictions (age/region/login)
            return None;
        }

        health.record_success();
        Some(json)
    }

    async fn try_direct_player_client(
        &self,
        video_id: &str,
        preferred_codec: &str,
        client_kind: PlayerClientKind,
        now_ms: u64,
    ) -> Option<ExtractedMedia> {
        let json = self.post_player_request(client_kind, video_id, now_ms).await?;
        let (ua, client_label) = match client_kind {
            PlayerClientKind::VisionOs => (VISIONOS_UA, "visionos"),
            PlayerClientKind::AndroidVr => (ANDROID_VR_UA, "android_vr"),
            PlayerClientKind::Ios => (IOS_UA, "ios"),
            PlayerClientKind::Android => (ANDROID_UA, "android"),
        };
        let mut media = parse_player_adaptive_formats(&json, video_id, ua)?;
        media.client_used = client_label.to_string();
        if has_preferred_audio_codec(&media.audio_formats, preferred_codec) {
            Some(media)
        } else {
            None
        }
    }

    async fn try_visionos_player_client(
        &self,
        video_id: &str,
        preferred_codec: &str,
        now_ms: u64,
    ) -> Option<ExtractedMedia> {
        let json = self
            .post_player_request(PlayerClientKind::VisionOs, video_id, now_ms)
            .await?;

        if let Some(mut media) = parse_player_adaptive_formats(&json, video_id, VISIONOS_UA) {
            media.client_used = "visionos".to_string();
            if has_preferred_audio_codec(&media.audio_formats, preferred_codec) {
                return Some(media);
            }
        }

        if preferred_codec != "aac" {
            return None;
        }

        let master_hls = json
            .pointer("/streamingData/hlsManifestUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())?;
        self.extract_hls_media(
            &json,
            video_id,
            master_hls,
            VISIONOS_UA,
            "visionos_hls",
            &self.visionos_health,
            now_ms,
        )
        .await
    }

    /// Fast recovery (~200-350ms) for mid-stream/seek 403s using `VISIONOS` direct or HLS.
    pub async fn try_visionos_recovery(
        &self,
        video_id: &str,
        preferred_codec: &str,
    ) -> Option<ExtractedMedia> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if self.visionos_health.is_cooled_down(now_ms) {
            return None;
        }
        self.ensure_warmed_up().await;
        self.try_visionos_player_client(video_id, preferred_codec, now_ms)
            .await
    }

    async fn try_ios_player_client(
        &self,
        video_id: &str,
        preferred_codec: &str,
        now_ms: u64,
    ) -> Option<ExtractedMedia> {
        let json = self
            .post_player_request(PlayerClientKind::Ios, video_id, now_ms)
            .await?;

        let mut media = parse_player_adaptive_formats(&json, video_id, IOS_UA);

        // Prefer direct AAC/Opus adaptive formats for fastest (~450-600ms) MSE startup
        if let Some(ref mut m) = media {
            m.client_used = "ios".to_string();
            if has_preferred_audio_codec(&m.audio_formats, preferred_codec) {
                return media;
            }
        }

        // Otherwise extract HLS audio playlist + segment URLs (for AAC)
        if preferred_codec != "aac" {
            return None;
        }

        let master_hls = json
            .pointer("/streamingData/hlsManifestUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())?;
        self.extract_hls_media(
            &json,
            video_id,
            master_hls,
            IOS_UA,
            "ios_hls",
            &self.ios_health,
            now_ms,
        )
        .await
    }

    /// Fetches only the iOS HLS audio manifest (~300-450ms) — ideal for fast seek/mid-stream
    /// recovery when direct YouTube adaptive URLs hit the ~900KB 403 PO-Token gate.
    pub async fn try_ios_hls_only(&self, video_id: &str) -> Option<ExtractedMedia> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if self.ios_health.is_cooled_down(now_ms) {
            return None;
        }
        let json = self
            .post_player_request(PlayerClientKind::Ios, video_id, now_ms)
            .await?;
        let master_hls = json
            .pointer("/streamingData/hlsManifestUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())?;
        self.extract_hls_media(
            &json,
            video_id,
            master_hls,
            IOS_UA,
            "ios_hls",
            &self.ios_health,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn extract_hls_media(
        &self,
        json: &Value,
        video_id: &str,
        master_hls: &str,
        ua: &str,
        client_label: &str,
        health: &ClientHealth,
        now_ms: u64,
    ) -> Option<ExtractedMedia> {
        let master_res = self
            .http
            .get(master_hls)
            .header("User-Agent", ua)
            .timeout(Duration::from_millis(3500))
            .send()
            .await
            .ok()?;
        if !master_res.status().is_success() {
            health.record_client_block(now_ms);
            return None;
        }
        let master_text = master_res.text().await.ok()?;
        let (audio_playlist_url, hls_abr, hls_fmt_id) = parse_master_hls_audio_info(&master_text)?;

        let sub_res = self
            .http
            .get(&audio_playlist_url)
            .header("User-Agent", ua)
            .timeout(Duration::from_millis(3500))
            .send()
            .await
            .ok()?;
        if !sub_res.status().is_success() {
            health.record_client_block(now_ms);
            return None;
        }
        let sub_text = sub_res.text().await.ok()?;
        let parsed = crate::sources::parse_hls_playlist_text(&audio_playlist_url, &sub_text);
        if parsed.segment_urls.is_empty() {
            return None;
        }

        let mut headers = HashMap::new();
        headers.insert("User-Agent".to_string(), ua.to_string());

        let hls_fmt = AudioFormatInfo {
            format_id: hls_fmt_id,
            ext: "m4a".to_string(),
            acodec: "aac".to_string(),
            abr: hls_abr as f64,
            asr: 44100,
            filesize: 0,
            filesize_approx: 0,
            protocol: "m3u8_native".to_string(),
            url: audio_playlist_url,
            available_at: 0,
            http_headers: headers,
            is_drc: false,
            hls_segments: parsed.segment_urls,
            hls_seg_durations: parsed.segment_durations,
            hls_init_url: parsed.init_url,
            hls_is_fmp4: parsed.is_fmp4,
        };

        let (title, artist, duration, thumbnail) = extract_player_video_details(json, video_id);
        Some(ExtractedMedia {
            id: video_id.to_string(),
            title,
            artist,
            album: String::new(),
            duration,
            thumbnail,
            audio_formats: vec![hls_fmt],
            client_used: client_label.to_string(),
        })
    }
}

const VISIONOS_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const ANDROID_VR_UA: &str =
    "com.google.android.apps.youtube.vr.oculus/1.62.27 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
const IOS_UA: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_1 like Mac OS X;)";
const ANDROID_UA: &str =
    "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip";

#[derive(Clone, Copy)]
enum PlayerClientKind {
    VisionOs,
    AndroidVr,
    Ios,
    Android,
}

fn has_preferred_audio_codec(formats: &[AudioFormatInfo], preferred_codec: &str) -> bool {
    formats.iter().any(|f| {
        if preferred_codec == "opus" {
            f.ext == "webm" || f.acodec.contains("opus")
        } else {
            f.ext == "m4a" || f.acodec.contains("mp4a") || f.acodec.contains("aac")
        }
    })
}

fn extract_player_video_details(json: &Value, video_id: &str) -> (String, String, u64, String) {
    let vd = json.get("videoDetails");
    let title = vd
        .and_then(|d| d.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let artist = vd
        .and_then(|d| d.get("author"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let duration = vd
        .and_then(|d| d.get("lengthSeconds"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| vd.and_then(|d| d.get("lengthSeconds")).and_then(|v| v.as_u64()))
        .unwrap_or(0);
    let thumbnail = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
    (title, artist, duration, thumbnail)
}

pub fn parse_player_adaptive_formats(
    json: &Value,
    video_id: &str,
    user_agent: &str,
) -> Option<ExtractedMedia> {
    let adaptive = json
        .pointer("/streamingData/adaptiveFormats")
        .and_then(|v| v.as_array())?;

    let mut headers = HashMap::new();
    if !user_agent.is_empty() {
        headers.insert("User-Agent".to_string(), user_agent.to_string());
    }

    let has_default_track_marker = adaptive.iter().any(|f| {
        f.pointer("/audioTrack/audioIsDefault")
            .and_then(|v| v.as_bool())
            == Some(true)
    });

    let mut audio_formats = Vec::new();
    for fmt in adaptive {
        let Some(url) = fmt.get("url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mime_type = fmt.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
        if !mime_type.starts_with("audio/") {
            continue;
        }
        if has_default_track_marker {
            if let Some(track_obj) = fmt.get("audioTrack") {
                if track_obj.get("audioIsDefault").and_then(|v| v.as_bool()) == Some(false) {
                    continue;
                }
            }
        }

        let itag = fmt
            .get("itag")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let ext = if mime_type.contains("audio/mp4") {
            "m4a".to_string()
        } else if mime_type.contains("audio/webm") {
            "webm".to_string()
        } else {
            continue;
        };

        let acodec = extract_codecs_param(mime_type).unwrap_or_else(|| {
            if ext == "webm" {
                "opus".to_string()
            } else {
                "mp4a.40.2".to_string()
            }
        });

        let bitrate_bps = fmt
            .get("averageBitrate")
            .and_then(|v| v.as_f64())
            .or_else(|| fmt.get("bitrate").and_then(|v| v.as_f64()))
            .unwrap_or(0.0);
        let abr = if bitrate_bps > 0.0 {
            bitrate_bps / 1000.0
        } else {
            128.0
        };

        let asr = fmt
            .get("audioSampleRate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u32>().ok())
            .or_else(|| {
                fmt.get("audioSampleRate")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32)
            })
            .unwrap_or(48000);

        let filesize = fmt
            .get("contentLength")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| fmt.get("contentLength").and_then(|v| v.as_u64()))
            .unwrap_or(0);

        let is_drc = fmt.get("isDrc").and_then(|v| v.as_bool()).unwrap_or(false)
            || fmt
                .pointer("/audioTrack/id")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.to_ascii_lowercase().contains("drc"));

        audio_formats.push(AudioFormatInfo {
            format_id: itag,
            ext,
            acodec,
            abr,
            asr,
            filesize,
            filesize_approx: filesize,
            protocol: "https".to_string(),
            url: url.to_string(),
            available_at: 0,
            http_headers: headers.clone(),
            is_drc,
            hls_segments: Vec::new(),
            hls_seg_durations: Vec::new(),
            hls_init_url: None,
            hls_is_fmp4: false,
        });
    }

    if audio_formats.is_empty() {
        return None;
    }

    let (title, artist, duration, thumbnail) = extract_player_video_details(json, video_id);
    Some(ExtractedMedia {
        id: video_id.to_string(),
        title,
        artist,
        album: String::new(),
        duration,
        thumbnail,
        audio_formats,
        client_used: String::new(),
    })
}

fn extract_codecs_param(mime_type: &str) -> Option<String> {
    let marker = "codecs=\"";
    let start = mime_type.find(marker)? + marker.len();
    let rest = &mime_type[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn parse_master_hls_audio_info(m3u8: &str) -> Option<(String, u64, String)> {
    let mut best: Option<(u64, String, String)> = None;
    for line in m3u8.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("#EXT-X-MEDIA:") || !trimmed.contains("TYPE=AUDIO") {
            continue;
        }
        let uri_marker = "URI=\"";
        let Some(start_idx) = trimmed.find(uri_marker) else {
            continue;
        };
        let rest = &trimmed[start_idx + uri_marker.len()..];
        let Some(end_idx) = rest.find('"') else {
            continue;
        };
        let uri = rest[..end_idx].to_string();
        if uri.is_empty() {
            continue;
        }
        let (score, fmt_id) = if trimmed.contains("GROUP-ID=\"235\"") {
            (256u64, "235".to_string())
        } else if trimmed.contains("GROUP-ID=\"234\"") || trimmed.contains("DEFAULT=YES") {
            (132u64, "234".to_string())
        } else {
            (64u64, "233".to_string())
        };
        if best.as_ref().is_none_or(|(b_score, _, _)| score > *b_score) {
            best = Some((score, uri, fmt_id));
        }
    }
    best.map(|(score, uri, fmt_id)| (uri, score, fmt_id))
}

#[cfg(test)]
#[allow(dead_code)]
fn parse_master_hls_audio(m3u8: &str) -> Option<String> {
    parse_master_hls_audio_info(m3u8).map(|(u, _, _)| u)
}

pub fn is_valid_album_id(id: &str) -> bool {
    static ALBUM_RE: once_cell::sync::Lazy<Regex> =
        once_cell::sync::Lazy::new(|| Regex::new(r"^(MPREb_|OLAK5uy_)[a-zA-Z0-9_-]{4,80}$").unwrap());
    ALBUM_RE.is_match(id)
}

pub fn is_valid_artist_id(id: &str) -> bool {
    static ARTIST_RE: once_cell::sync::Lazy<Regex> = once_cell::sync::Lazy::new(|| {
        Regex::new(r"^(UC|FEmusic_library_privately_owned_artist)[a-zA-Z0-9_-]{2,64}$").unwrap()
    });
    ARTIST_RE.is_match(id)
}

pub fn format_seconds(sec: u64) -> String {
    if sec == 0 {
        return String::new();
    }
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let r = sec % 60;
    if h > 0 {
        format!("{h}:{m:02}:{r:02}")
    } else {
        format!("{m}:{r:02}")
    }
}

pub fn parse_duration_to_seconds(text: &str) -> u64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let parts: Option<Vec<u64>> = trimmed
        .split(':')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect();
    let Some(parts) = parts else {
        return 0;
    };
    match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [m, s] => m * 60 + s,
        [s] => *s,
        _ => 0,
    }
}

pub fn upgrade_thumbnail_url(raw_url: &str, size: u32) -> String {
    if raw_url.is_empty() {
        return String::new();
    }
    if raw_url.contains("googleusercontent.com") || raw_url.contains("ggpht.com") {
        static THUMB_RE: once_cell::sync::Lazy<Regex> =
            once_cell::sync::Lazy::new(|| Regex::new(r"=w\d+-h\d+").unwrap());
        return THUMB_RE
            .replace(raw_url, format!("=w{size}-h{size}").as_str())
            .to_string();
    }
    raw_url.to_string()
}

fn generate_visitor_data() -> String {
    let id: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(11)
        .map(char::from)
        .collect();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000);

    let mut bytes = Vec::with_capacity(24);
    bytes.push(0x0a); // field 1 (string id)
    bytes.push(id.len() as u8);
    bytes.extend_from_slice(id.as_bytes());
    bytes.push(0x28); // field 5 (int32 timestamp)
    let mut v = ts;
    while v >= 0x80 {
        bytes.push(((v & 0x7f) | 0x80) as u8);
        v >>= 7;
    }
    bytes.push(v as u8);

    URL_SAFE_NO_PAD.encode(bytes)
}

fn create_cursor_id(prefix: &str) -> String {
    let mut bytes = [0u8; 6];
    rand::thread_rng().fill(&mut bytes);
    format!("{prefix}_{}", hex::encode(bytes))
}

fn extract_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(|x| x.as_str()) {
        return s.trim().to_string();
    }
    if let Some(runs) = v.get("runs").and_then(|x| x.as_array()) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
            .collect();
        return joined.trim().to_string();
    }
    String::new()
}

fn extract_thumbnails(item: &Value, video_id: &str) -> (String, String) {
    let list = item
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .or_else(|| item.pointer("/thumbnailRenderer/musicThumbnailRenderer/thumbnail/thumbnails"))
        .or_else(|| item.pointer("/thumbnail/thumbnails"))
        .or_else(|| item.get("thumbnails"))
        .and_then(|v| v.as_array());

    let mut pairs: Vec<(u64, String)> = list
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let url = entry.get("url").and_then(|v| v.as_str())?;
                    let width = entry.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
                    Some((width, url.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    pairs.sort_by(|a, b| b.0.cmp(&a.0));
    let best_raw = pairs
        .first()
        .map(|p| p.1.clone())
        .unwrap_or_else(|| {
            if video_id.is_empty() {
                String::new()
            } else {
                format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")
            }
        });
    let medium_raw = pairs
        .last()
        .map(|p| p.1.clone())
        .unwrap_or_else(|| best_raw.clone());

    (
        upgrade_thumbnail_url(&medium_raw, 226),
        upgrade_thumbnail_url(&best_raw, 544),
    )
}

fn extract_duration_from_runs(runs: Option<&Vec<Value>>) -> Option<String> {
    static DUR_RE: once_cell::sync::Lazy<Regex> =
        once_cell::sync::Lazy::new(|| Regex::new(r"^\d+(?::[0-5]\d)+$").unwrap());
    let runs = runs?;
    for run in runs.iter().rev() {
        if let Some(txt) = run.get("text").and_then(|v| v.as_str()) {
            let clean = txt.trim();
            if DUR_RE.is_match(clean) {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn extract_artist_details_from_runs(runs: &[Value]) -> Vec<ArtistDetail> {
    let mut details = Vec::new();
    for run in runs {
        let text = run
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() || text == "•" || text == "," || text == "&" {
            continue;
        }
        let browse_id = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let page_type = run
            .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !browse_id.is_empty()
            && (browse_id.starts_with("UC")
                || page_type == "MUSIC_PAGE_TYPE_ARTIST"
                || page_type == "MUSIC_PAGE_TYPE_USER_CHANNEL")
        {
            details.push(ArtistDetail {
                name: text.to_string(),
                id: browse_id.to_string(),
            });
        }
    }
    details
}

fn extract_artist_details(item: &Value) -> Vec<ArtistDetail> {
    let run_sources = [
        item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs"),
        item.pointer("/longBylineText/runs"),
        item.pointer("/shortBylineText/runs"),
        item.pointer("/ownerText/runs"),
        item.pointer("/subtitle/runs"),
    ];

    for source in run_sources.into_iter().flatten() {
        if let Some(runs) = source.as_array() {
            let found = extract_artist_details_from_runs(runs);
            if !found.is_empty() {
                return found;
            }
        }
    }

    for key in ["shortBylineText", "longBylineText", "ownerText", "subtitle"] {
        let byline = extract_text(item.get(key));
        if !byline.is_empty() {
            let parts: Vec<&str> = byline
                .split('•')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(first) = parts.first() {
                let is_kind = matches!(
                    first.to_ascii_lowercase().as_str(),
                    "song" | "video" | "single" | "ep"
                );
                let candidate = if is_kind && parts.len() > 1 {
                    parts[1]
                } else {
                    first
                };
                if !candidate.is_empty() && !looks_like_views_or_duration(candidate) {
                    return vec![ArtistDetail {
                        name: candidate.to_string(),
                        id: String::new(),
                    }];
                }
            }
        }
    }

    let flex1 = extract_text(
        item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text"),
    );
    if !flex1.is_empty() {
        let parts: Vec<&str> = flex1
            .split('•')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(first) = parts.first() {
            let is_kind = matches!(
                first.to_ascii_lowercase().as_str(),
                "song" | "video" | "single" | "ep"
            );
            let candidate = if is_kind && parts.len() > 1 {
                parts[1]
            } else {
                first
            };
            if !candidate.is_empty() && !looks_like_views_or_duration(candidate) {
                return vec![ArtistDetail {
                    name: candidate.to_string(),
                    id: String::new(),
                }];
            }
        }
    }

    vec![ArtistDetail {
        name: "Unknown Artist".to_string(),
        id: String::new(),
    }]
}

fn looks_like_views_or_duration(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("views") || lower.contains("plays") || lower.contains("lượt xem")
}

pub fn normalize_track(raw: &Value, fallback_type: &str) -> Option<Track> {
    let item = raw
        .get("musicResponsiveListItemRenderer")
        .or_else(|| raw.get("musicTwoRowItemRenderer"))
        .or_else(|| raw.get("playlistPanelVideoRenderer"))
        .or_else(|| raw.pointer("/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer"))
        .or_else(|| raw.get("videoRenderer"))
        .unwrap_or(raw);

    let id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.get("videoId"))
        .or_else(|| item.pointer("/navigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .or_else(|| item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let title = {
        let t1 = extract_text(item.get("title"));
        if !t1.is_empty() {
            t1
        } else {
            extract_text(
                item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text"),
            )
        }
    };
    if title.is_empty() {
        return None;
    }

    let artist_details = extract_artist_details(item);
    let artists: Vec<String> = artist_details.iter().map(|a| a.name.clone()).collect();
    let artist = artists.join(", ");
    let artist_id = artist_details
        .iter()
        .find(|a| !a.id.is_empty())
        .map(|a| a.id.clone())
        .unwrap_or_default();

    let mut duration_text = extract_text(item.get("lengthText"));
    if duration_text.is_empty() {
        duration_text = extract_duration_from_runs(
            item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs")
                .and_then(|v| v.as_array()),
        )
        .or_else(|| {
            extract_duration_from_runs(
                item.pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs")
                    .and_then(|v| v.as_array()),
            )
        })
        .unwrap_or_default();
    }
    let mut duration_seconds = parse_duration_to_seconds(&duration_text);
    if duration_text.is_empty() && duration_seconds > 0 {
        duration_text = format_seconds(duration_seconds);
    }
    if duration_seconds == 0 && !duration_text.is_empty() {
        duration_seconds = parse_duration_to_seconds(&duration_text);
    }

    let (album, album_id) = [
        item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text/runs"),
        item.pointer("/flexColumns/2/musicResponsiveListItemFlexColumnRenderer/text/runs"),
        item.pointer("/longBylineText/runs"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|v| v.as_array())
    .flat_map(|runs| runs.iter())
    .find_map(|run| {
        let bid = run
            .pointer("/navigationEndpoint/browseEndpoint/browseId")
            .and_then(|v| v.as_str())?;
        if bid.starts_with("MPR") {
            let title = run
                .get("text")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())?;
            Some((title, bid.to_string()))
        } else {
            None
        }
    })
    .unwrap_or_default();

    let (thumbnail, high_res_thumbnail) = extract_thumbnails(item, &id);

    let video_type = item
        .pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType")
        .or_else(|| item.pointer("/navigationEndpoint/watchEndpoint/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let kind = match video_type {
        "MUSIC_VIDEO_TYPE_ATV" => "song".to_string(),
        "MUSIC_VIDEO_TYPE_UGC" | "MUSIC_VIDEO_TYPE_OMV" => "video".to_string(),
        _ => fallback_type.to_string(),
    };

    let is_explicit = item
        .get("badges")
        .or_else(|| item.get("subtitleBadges"))
        .and_then(|v| v.as_array())
        .map(|badges| {
            badges.iter().any(|b| {
                let s = b.to_string().to_ascii_lowercase();
                s.contains("explicit")
            })
        })
        .unwrap_or(false);

    Some(Track {
        id,
        title,
        artist,
        artists,
        artist_id,
        artist_details,
        album,
        album_id,
        duration_seconds,
        duration_text,
        thumbnail,
        high_res_thumbnail,
        kind,
        is_explicit,
    })
}

fn normalize_playlist_item(raw: &Value) -> Option<PlaylistSummary> {
    let item = raw
        .get("musicTwoRowItemRenderer")
        .or_else(|| raw.get("musicResponsiveListItemRenderer"))
        .unwrap_or(raw);
    let browse_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
    if playlist_id.is_empty() {
        return None;
    }
    let valid_prefix = ["PL", "LM", "LL", "RD", "OLAK", "UU", "FL"]
        .iter()
        .any(|p| playlist_id.starts_with(p))
        || browse_id.starts_with("VL");
    if !valid_prefix {
        return None;
    }
    let title = {
        let t = extract_text(item.get("title"));
        if !t.is_empty() {
            t
        } else {
            extract_text(
                item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text"),
            )
        }
    };
    if title.is_empty() {
        return None;
    }
    let subtitle = {
        let s = extract_text(item.get("subtitle"));
        if !s.is_empty() {
            s
        } else {
            extract_text(
                item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text"),
            )
        }
    };
    let (thumbnail, high_res_thumbnail) = extract_thumbnails(item, "");
    Some(PlaylistSummary {
        id: playlist_id.to_string(),
        title,
        subtitle,
        thumbnail,
        high_res_thumbnail,
    })
}

fn extract_continuation_token(obj: &Value) -> Option<String> {
    obj.pointer("/continuations/0/nextContinuationData/continuation")
        .or_else(|| obj.pointer("/continuations/0/reloadContinuationData/continuation"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn extract_radio_continuation_token(obj: &Value) -> Option<String> {
    obj.pointer("/continuations/0/nextRadioContinuationData/continuation")
        .or_else(|| obj.pointer("/continuations/0/nextContinuationData/continuation"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn extract_playlist_panel(json: &Value) -> Option<Value> {
    if let Some(panel) = json.pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs/0/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer") {
        return Some(panel.clone());
    }
    find_first_key(json, "playlistPanelRenderer").cloned()
}

fn find_automix_endpoint(panel: &Value) -> Option<(String, Option<String>)> {
    let contents = panel.get("contents")?.as_array()?;
    for item in contents {
        let Some(nav) = item.pointer("/automixPreviewVideoRenderer/content/automixPlaylistVideoRenderer/navigationEndpoint") else {
            continue;
        };
        let Some(wp) = nav
            .get("watchPlaylistEndpoint")
            .or_else(|| nav.get("watchEndpoint"))
        else {
            continue;
        };
        if let Some(pl) = wp.get("playlistId").and_then(|v| v.as_str()) {
            let params = wp
                .get("params")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            return Some((pl.to_string(), params));
        }
    }
    None
}

fn find_watch_tab_browse_id(json: &Value, target_page_type: &str) -> Option<String> {
    let tabs = json
        .pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")?
        .as_array()?;
    for tab in tabs {
        let page_type = tab
            .pointer("/tabRenderer/endpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if page_type == target_page_type {
            return tab
                .pointer("/tabRenderer/endpoint/browseEndpoint/browseId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
        }
    }
    None
}

fn find_first_artist_browse_id(json: &Value) -> Option<String> {
    let item = find_first_key(json, "musicResponsiveListItemRenderer")?;
    item.pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn parse_artist_header_info(page: &Value, id: &str, fallback_name: &str) -> ArtistInfo {
    let mut info = ArtistInfo {
        id: id.to_string(),
        name: if fallback_name.is_empty() {
            "Artist".to_string()
        } else {
            fallback_name.to_string()
        },
        thumbnail: String::new(),
        subscribers: String::new(),
        description: String::new(),
    };

    let hdr = page
        .pointer("/header/musicImmersiveHeaderRenderer")
        .or_else(|| page.pointer("/header/musicVisualHeaderRenderer"))
        .or_else(|| page.pointer("/header/musicHeaderRenderer"));

    if let Some(h) = hdr {
        let h_title = extract_text(h.get("title"));
        if !h_title.is_empty() {
            info.name = h_title;
        }
        let (_, hi_thumb) = extract_thumbnails(h, "");
        if !hi_thumb.is_empty() {
            info.thumbnail = hi_thumb;
        }
        let subs = h
            .pointer("/subscriptionButton/subscribeButtonRenderer/subscriberCountText")
            .map(|v| extract_text(Some(v)))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/longSubscriberCountText")
                    .map(|v| extract_text(Some(v)))
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                h.pointer("/subscriptionButton/subscribeButtonRenderer/shortSubscriberCountText")
                    .map(|v| extract_text(Some(v)))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        info.subscribers = subs;
        info.description = extract_text(h.get("description"));
    }
    info
}

fn is_valid_artist_name(name: &str) -> bool {
    let clean = name.trim();
    if clean.is_empty() || clean.len() > 100 {
        return false;
    }
    let lower = clean.to_lowercase();
    if matches!(
        lower.as_str(),
        "unknown artist" | "various artists" | "artist" | "youtube" | "nghệ sĩ"
    ) {
        return false;
    }
    !looks_like_views_or_duration(clean)
}

fn split_artist_names(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for seg in raw.split([',', '&', '×', ';']) {
        let trimmed = seg.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    parts
}

fn clean_artist_subtitle(raw: &str) -> String {
    let parts: Vec<&str> = raw
        .split('•')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("artist") && *s != "Nghệ sĩ")
        .collect();
    parts.join(" • ")
}

fn normalize_artist_item(raw: &Value) -> Option<ArtistCard> {
    let item = raw
        .get("musicResponsiveListItemRenderer")
        .or_else(|| raw.get("musicTwoRowItemRenderer"))
        .unwrap_or(raw);

    let browse_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .or_else(|| {
            item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/browseEndpoint/browseId")
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");

    let page_type = item
        .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
        .or_else(|| {
            item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
        })
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if !is_valid_artist_id(browse_id) && page_type != "MUSIC_PAGE_TYPE_ARTIST" {
        return None;
    }

    let name = {
        let t = extract_text(item.get("title"));
        if !t.is_empty() {
            t
        } else {
            extract_text(
                item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text"),
            )
        }
    };
    if !is_valid_artist_name(&name) {
        return None;
    }

    let raw_sub = {
        let s = extract_text(item.get("subtitle"));
        if !s.is_empty() {
            s
        } else {
            extract_text(
                item.pointer("/flexColumns/1/musicResponsiveListItemFlexColumnRenderer/text"),
            )
        }
    };
    let subscribers = clean_artist_subtitle(&raw_sub);
    let (thumb, hi_thumb) = extract_thumbnails(item, "");
    Some(ArtistCard {
        id: browse_id.to_string(),
        name,
        thumbnail: if hi_thumb.is_empty() { thumb } else { hi_thumb },
        subscribers,
    })
}

fn find_first_artist_card(json: &Value) -> Option<ArtistCard> {
    let item = find_first_key(json, "musicResponsiveListItemRenderer")
        .or_else(|| find_first_key(json, "musicTwoRowItemRenderer"))?;
    normalize_artist_item(item)
}

struct TopicDef {
    id: &'static str,
    label: &'static str,
    query: &'static str,
    keywords: &'static [&'static str],
    artists: &'static [&'static str],
}

const TOPIC_CATALOG: &[TopicDef] = &[
    TopicDef {
        id: "kpop",
        label: "K-Pop",
        query: "K-Pop songs",
        keywords: &["k-pop", "kpop", "korean pop", "ost korea", "kdrama"],
        artists: &[
            "bts", "blackpink", "newjeans", "aespa", "seventeen", "stray kids", "twice", "ive",
            "le sserafim", "iu", "exo", "bigbang", "taeyeon", "jennie", "rosé", "jung kook",
            "jungkook", "jimin", "v", "suga", "j-hope", "(g)i-dle", "itzy", "nct", "nct 127",
            "nct dream", "enhypen", "illit", "babymonster", "day6", "baekhyun", "red velvet",
            "txt", "tomorrow x together", "kiss of life", "lee mujin", "paul kim", "heize",
            "akmu", "zico", "dean", "crush", "bibi", "g-dragon", "2ne1", "mamamoo", "ateez",
            "treasure", "riize", "boynextdoor", "zerobaseone", "plave", "stayc", "oh my girl",
            "punch", "bol4", "epik high", "jay park", "taeyang", "psy", "hwasa",
        ],
    },
    TopicDef {
        id: "jpop",
        label: "J-Pop",
        query: "J-Pop Japanese songs",
        keywords: &["j-pop", "jpop", "japanese pop", "anime", "vocaloid", "city pop"],
        artists: &[
            "yoasobi", "kenshi yonezu", "ado", "fujii kaze", "official hige dandism",
            "king gnu", "lisa", "aimer", "radwimps", "yorushika", "vaundy", "eve",
            "mrs. green apple", "yuuri", "creepy nuts", "aimyon", "back number", "zutomayo",
            "milet", "imase", "atarashii gakko!", "hikaru utada", "utada hikaru", "one ok rock",
            "kana-boon", "spyair", "kensuke ushio", "tatsuro yamashita", "mariya takeuchi",
            "miki matsubara", "anri", "daoko", "reol", "tuki.", "natori", "kocchi no kento",
            "sekai no owari", "spitz", "bump of chicken", "yama", "sheena ringo", "chanmina",
            "sixtones",
        ],
    },
    TopicDef {
        id: "vpop",
        label: "V-Pop",
        query: "Nhạc trẻ V-Pop songs",
        keywords: &["v-pop", "vpop", "nhạc việt", "nhạc trẻ", "vietnamese", "bolero"],
        artists: &[
            "sơn tùng m-tp", "đen", "đen vâu", "vũ.", "hoàng dũng", "mỹ tâm", "bích phương",
            "tlinh", "mck", "rpt mck", "hieuthuhai", "wren evans", "low g", "amee", "mono",
            "trúc nhân", "hà anh tuấn", "phan mạnh quỳnh", "hòa minzy", "erik", "đức phúc",
            "min", "justatee", "rhymastic", "binz", "karik", "soobin", "soobin hoàng sơn",
            "touliver", "da lab", "cá hồi hoang", "ngọt", "chillies", "obito", "bùi công nam",
            "tăng duy tân", "quang hùng masterd", "phương mỹ chi", "jack", "thịnh suy",
            "hương tràm", "noo phước thịnh", "đông nhi", "tóc tiên", "chi pu", "orange",
            "lyly", "anh tú", "quân a.p", "trung quân", "văn mai hương", "bùi anh tuấn",
            "khắc việt", "lê bảo bình", "phùng khánh linh", "marzuz", "wean", "hurrykng",
            "rhyder", "dương domic", "wxrdie", "andree right hand", "suboi",
        ],
    },
    TopicDef {
        id: "cpop",
        label: "C-Pop",
        query: "Mandopop C-Pop songs",
        keywords: &["c-pop", "cpop", "mandopop", "cantopop", "nhạc hoa", "cổ phong"],
        artists: &[
            "jay chou", "eason chan", "jj lin", "g.e.m.", "eric chou", "mayday",
            "accusefive", "jolin tsai", "wang leehom", "david tao", "hebe tien", "crowd lu",
        ],
    },
    TopicDef {
        id: "lofi",
        label: "Lo-fi & Chill",
        query: "Lofi chill hip hop beats",
        keywords: &["lo-fi", "lofi", "chill", "study", "sleep", "ambient", "coffee", "chillhop", "beats"],
        artists: &[
            "nujabes", "joji", "lofi girl", "jinsang", "potsu", "idealism", "eevee",
            "kupla", "tomppabeats", "rook1e", "keshi",
        ],
    },
    TopicDef {
        id: "pop",
        label: "Pop Hits",
        query: "Pop hits songs",
        keywords: &["pop", "us-uk", "us uk", "dance pop", "synthpop", "mainstream"],
        artists: &[
            "taylor swift", "ariana grande", "billie eilish", "dua lipa", "olivia rodrigo",
            "sabrina carpenter", "justin bieber", "ed sheeran", "adele", "lady gaga",
            "katy perry", "shawn mendes", "maroon 5", "harry styles", "miley cyrus",
            "rihanna", "beyoncé", "coldplay", "onerepublic", "charlie puth", "bruno mars",
            "chappell roan", "charli xcx", "troye sivan", "gracie abrams", "tate mcrae",
            "sam smith", "sia", "selena gomez", "camila cabello", "the kid laroi",
        ],
    },
    TopicDef {
        id: "hiphop",
        label: "Hip-Hop & Rap",
        query: "Hip-Hop Rap songs",
        keywords: &["hip-hop", "hip hop", "rap", "trap", "drill", "freestyle", "boom bap"],
        artists: &[
            "kendrick lamar", "drake", "travis scott", "j. cole", "kanye west", "eminem",
            "tyler, the creator", "playboi carti", "metro boomin", "future", "21 savage",
            "snoop dogg", "nas", "nicki minaj", "cardi b", "post malone", "lil uzi vert",
            "asap rocky", "a$ap rocky", "doja cat", "megan thee stallion", "central cee",
        ],
    },
    TopicDef {
        id: "rnb",
        label: "R&B & Soul",
        query: "R&B Soul songs",
        keywords: &["r&b", "rnb", "soul", "neo soul", "slow jam"],
        artists: &[
            "the weeknd", "sza", "frank ocean", "daniel caesar", "h.e.r.", "bryson tiller",
            "summer walker", "khalid", "giveon", "brent faiyaz", "usher", "alicia keys",
            "john legend", "anderson .paak", "kali uchis", "victoria monét", "steve lacy",
        ],
    },
    TopicDef {
        id: "indie",
        label: "Indie & Alt",
        query: "Indie Alternative songs",
        keywords: &["indie", "alternative", "bedroom pop", "shoegaze", "dream pop"],
        artists: &[
            "arctic monkeys", "tame impala", "cigarettes after sex", "the neighbourhood",
            "clairo", "beabadoobee", "laufey", "mac demarco", "men i trust", "mitski",
            "phoebe bridgers", "wave to earth", "hybs", "rex orange county", "the 1975",
            "foster the people", "glass animals", "two door cinema club", "d4vd",
        ],
    },
    TopicDef {
        id: "edm",
        label: "EDM & Electronic",
        query: "EDM Electronic dance songs",
        keywords: &["edm", "electronic", "house", "techno", "trance", "dubstep", "synthwave", "phonk", "remix"],
        artists: &[
            "alan walker", "martin garrix", "avicii", "calvin harris", "david guetta", "zedd",
            "marshmello", "kygo", "illenium", "porter robinson", "madeon", "daft punk",
            "fred again..", "skrillex", "the chainsmokers", "tiësto", "disclosure",
        ],
    },
    TopicDef {
        id: "rock",
        label: "Rock",
        query: "Rock songs",
        keywords: &["rock", "metal", "punk", "grunge", "hard rock"],
        artists: &[
            "linkin park", "queen", "nirvana", "metallica", "green day", "foo fighters",
            "radiohead", "muse", "imagine dragons", "fall out boy", "paramore",
            "bring me the horizon", "my chemical romance", "the beatles", "ac/dc",
            "red hot chili peppers", "oasis", "coldplay", "twenty one pilots",
        ],
    },
    TopicDef {
        id: "acoustic",
        label: "Acoustic & Ballad",
        query: "Acoustic Ballad songs",
        keywords: &["acoustic", "ballad", "unplugged", "piano", "guitar"],
        artists: &["james arthur", "lewis capaldi", "dean lewis", "calum scott", "kodaline"],
    },
    TopicDef {
        id: "jazz",
        label: "Jazz & Classical",
        query: "Jazz Classical instrumental music",
        keywords: &["jazz", "classical", "bossa nova", "symphony", "orchestra", "instrumental"],
        artists: &["chet baker", "miles davis", "bill evans", "joe hisaishi", "yiruma", "ludovico einaudi"],
    },
    TopicDef {
        id: "latin",
        label: "Latin",
        query: "Latin Reggaeton songs",
        keywords: &["latin", "reggaeton", "bachata", "salsa"],
        artists: &["bad bunny", "karol g", "peso pluma", "j balvin", "shakira", "rosalía", "feid"],
    },
];

fn has_hangul(text: &str) -> bool {
    text.chars().any(|c| {
        ('\u{AC00}'..='\u{D7AF}').contains(&c)
            || ('\u{1100}'..='\u{11FF}').contains(&c)
            || ('\u{3130}'..='\u{318F}').contains(&c)
    })
}

fn has_kana(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{3040}'..='\u{30FF}').contains(&c))
}

fn has_cjk_ideograph(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn has_vietnamese_diacritics(text: &str) -> bool {
    const VI_CHARS: &str = "ăâđêôơưĂÂĐÊÔƠƯáàảãạấầẩẫậắằẳẵặéèẻẽẹếềểễệíìỉĩịóòỏõọốồổỗộớờởỡợúùủũụứừửữựýỳỷỹỵ";
    text.chars().any(|c| VI_CHARS.contains(c))
}

fn contains_keyword_token(haystack_lower: &str, kw: &str) -> bool {
    if kw.len() >= 5 || kw.contains(' ') || kw.contains('-') {
        return haystack_lower.contains(kw);
    }
    haystack_lower
        .split(|c: char| !c.is_alphanumeric() && c != '&')
        .any(|word| word == kw)
}

fn is_clean_music_track(track: &Track, allow_long: bool) -> bool {
    let max_secs = if allow_long { 720 } else { 540 };
    if track.duration_seconds > max_secs {
        return false;
    }
    let lower = track.title.to_lowercase();
    const SPAM_PATTERNS: &[&str] = &[
        "mashup",
        "nonstop",
        "liên khúc",
        "lộn xộn",
        "1 hour",
        "2 hours",
        "tuyển tập",
        "full album",
        "500k",
        "j-pop mix",
        "k-pop mix",
        "v-pop mix",
    ];
    !SPAM_PATTERNS.iter().any(|p| lower.contains(p))
}

fn score_track_for_topic(track: &Track, topic_id: &str, custom_query: &str) -> f64 {
    let mut score = if track.kind == "song" { 1.5 } else { 0.0 };
    let combined = format!("{} {} {}", track.title, track.artist, track.album);
    let combined_lower = combined.to_lowercase();
    let artist_tokens: Vec<String> = split_artist_names(&track.artist)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();

    if let Some(def) = TOPIC_CATALOG.iter().find(|d| d.id == topic_id) {
        for tok in &artist_tokens {
            if def.artists.iter().any(|a| a == tok) {
                score += 6.0;
                break;
            }
        }
        for kw in def.keywords {
            if contains_keyword_token(&combined_lower, kw) {
                score += 2.5;
                break;
            }
        }
    } else if !custom_query.is_empty() {
        let q_lower = custom_query.to_lowercase();
        if combined_lower.contains(&q_lower) {
            score += 3.0;
        }
    }

    match topic_id {
        "jpop" => {
            if has_kana(&combined) {
                score += 6.0;
            } else if has_hangul(&combined) {
                score -= 5.0;
            }
            if let Some(kpop_def) = TOPIC_CATALOG.iter().find(|d| d.id == "kpop") {
                if artist_tokens.iter().any(|tok| kpop_def.artists.iter().any(|a| a == tok)) {
                    score -= 4.0;
                }
            }
        }
        "kpop" => {
            if has_hangul(&combined) {
                score += 6.0;
            } else if has_kana(&combined) {
                score -= 4.0;
            }
        }
        "vpop" => {
            if has_vietnamese_diacritics(&combined) {
                score += 6.0;
            }
        }
        "cpop" => {
            if has_cjk_ideograph(&combined) && !has_kana(&combined) && !has_hangul(&combined) {
                score += 6.0;
            }
        }
        _ => {}
    }

    score
}

fn detect_user_topics(
    history: &[SeedTrackInput],
    likes: &[SeedTrackInput],
    followed_artists: &[SeedArtistInput],
    vibes: &[String],
    custom_topics: &[String],
    hidden_topics: &[String],
) -> Vec<TopicShelf> {
    let hidden_set: HashSet<String> = hidden_topics
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let is_hidden = |id: &str, label: &str| -> bool {
        hidden_set.contains(&id.to_lowercase()) || hidden_set.contains(&label.to_lowercase())
    };

    let mut scores: HashMap<&'static str, f64> = HashMap::new();

    let mut score_entry = |title: &str, artist: &str, album: &str, weight: f64| {
        let combined = format!("{title} {artist} {album}");
        let combined_lower = combined.to_lowercase();
        let artist_tokens: Vec<String> = split_artist_names(artist)
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect();

        if has_hangul(&combined) {
            *scores.entry("kpop").or_insert(0.0) += 3.5 * weight;
        }
        if has_kana(&combined) {
            *scores.entry("jpop").or_insert(0.0) += 3.5 * weight;
        } else if has_cjk_ideograph(&combined) && !has_hangul(&combined) {
            *scores.entry("cpop").or_insert(0.0) += 2.2 * weight;
        }
        if has_vietnamese_diacritics(&combined) {
            *scores.entry("vpop").or_insert(0.0) += 3.0 * weight;
        }

        for def in TOPIC_CATALOG {
            let mut matched = false;
            for tok in &artist_tokens {
                if def.artists.iter().any(|a| a == tok) {
                    *scores.entry(def.id).or_insert(0.0) += 3.2 * weight;
                    matched = true;
                    break;
                }
            }
            if !matched {
                for kw in def.keywords {
                    if contains_keyword_token(&combined_lower, kw) {
                        *scores.entry(def.id).or_insert(0.0) += 2.2 * weight;
                        break;
                    }
                }
            }
        }
    };

    for a in followed_artists {
        if let Some(name) = a.name.as_deref() {
            score_entry("", name, "", 2.0);
        }
    }
    for t in likes.iter().take(30) {
        score_entry(
            t.title.as_deref().unwrap_or(""),
            t.artist.as_deref().unwrap_or(""),
            t.album.as_deref().unwrap_or(""),
            1.6,
        );
    }
    for t in history.iter().take(30) {
        let play_boost = (t.play_count.unwrap_or(1).clamp(1, 16) as f64).sqrt();
        score_entry(
            t.title.as_deref().unwrap_or(""),
            t.artist.as_deref().unwrap_or(""),
            t.album.as_deref().unwrap_or(""),
            play_boost,
        );
    }

    for v in vibes.iter().take(8) {
        let clean = v.trim();
        if clean.is_empty() {
            continue;
        }
        let lower = clean.to_lowercase();
        for def in TOPIC_CATALOG {
            if def.label.to_lowercase() == lower
                || def.keywords.iter().any(|kw| contains_keyword_token(&lower, kw))
            {
                *scores.entry(def.id).or_insert(0.0) += 1.2;
            }
        }
    }

    let mut ranked: Vec<(&TopicDef, f64)> = TOPIC_CATALOG
        .iter()
        .filter(|def| !is_hidden(def.id, def.label))
        .filter_map(|def| scores.get(def.id).map(|&s| (def, s)))
        .filter(|(_, s)| *s > 0.0)
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut out: Vec<TopicShelf> = ranked
        .into_iter()
        .take(5)
        .map(|(def, _)| TopicShelf {
            id: def.id.to_string(),
            label: def.label.to_string(),
            query: def.query.to_string(),
            tracks: vec![],
            next_cursor: None,
            has_more: false,
        })
        .collect();

    // Append user-added custom tags (or restore catalog matches if user re-added them)
    for raw in custom_topics.iter().take(16) {
        let clean = raw.trim();
        if clean.is_empty() {
            continue;
        }
        let lower = clean.to_lowercase();
        if let Some(def) = TOPIC_CATALOG.iter().find(|d| {
            d.id == lower
                || d.label.eq_ignore_ascii_case(clean)
                || d.keywords.iter().any(|k| *k == lower)
        }) {
            if !is_hidden(def.id, def.label) && !out.iter().any(|t| t.id == def.id) {
                out.push(TopicShelf {
                    id: def.id.to_string(),
                    label: def.label.to_string(),
                    query: def.query.to_string(),
                    tracks: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            }
            continue;
        }
        let slug: String = lower
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let id = format!("vibe_{}", slug.trim_matches('_'));
        if !is_hidden(&id, clean)
            && !out.iter().any(|t| t.id == id || t.label.eq_ignore_ascii_case(clean))
        {
            out.push(TopicShelf {
                id,
                label: clean.to_string(),
                query: format!("{clean} songs"),
                tracks: vec![],
                next_cursor: None,
                has_more: false,
            });
        }
    }

    for default_id in ["pop", "kpop", "jpop", "lofi"] {
        if out.len() >= 4 {
            break;
        }
        if out.iter().any(|t| t.id == default_id) {
            continue;
        }
        if let Some(def) = TOPIC_CATALOG.iter().find(|d| d.id == default_id) {
            if !is_hidden(def.id, def.label) {
                out.push(TopicShelf {
                    id: def.id.to_string(),
                    label: def.label.to_string(),
                    query: def.query.to_string(),
                    tracks: vec![],
                    next_cursor: None,
                    has_more: false,
                });
            }
        }
    }

    out
}

fn resolve_topic_query(topic_id: &str, custom_query: &str) -> (String, String) {
    let clean_id = topic_id.trim().to_lowercase();
    if let Some(def) = TOPIC_CATALOG.iter().find(|d| d.id == clean_id) {
        return (def.id.to_string(), def.query.to_string());
    }
    let clean_query: String = custom_query.trim().chars().take(80).collect();
    if clean_query.is_empty() {
        return (String::new(), String::new());
    }
    let key = if clean_id.is_empty() {
        format!("q:{}", clean_query.to_lowercase())
    } else {
        clean_id
    };
    (key, clean_query)
}

fn partition_topic_tracks(
    raw_tracks: Vec<Track>,
    skipped_set: &HashSet<&str>,
    limit: usize,
) -> (Vec<Track>, Vec<Track>) {
    let mut final_tracks = Vec::new();
    let mut overflow = Vec::new();
    let mut artist_counts: HashMap<String, usize> = HashMap::new();

    for t in raw_tracks {
        if skipped_set.contains(t.id.as_str()) {
            continue;
        }
        if final_tracks.len() < limit {
            let key = t.artist.to_lowercase();
            let cnt = artist_counts.entry(key).or_insert(0);
            if *cnt >= 2 {
                overflow.push(t);
                continue;
            }
            *cnt += 1;
            final_tracks.push(t);
        } else {
            overflow.push(t);
        }
    }
    let mut remaining = Vec::new();
    for t in overflow {
        if final_tracks.len() < limit {
            final_tracks.push(t);
        } else {
            remaining.push(t);
        }
    }
    (final_tracks, remaining)
}

fn find_first_key<'a>(val: &'a Value, target: &str) -> Option<&'a Value> {
    match val {
        Value::Object(map) => {
            if let Some(found) = map.get(target) {
                return Some(found);
            }
            for child in map.values() {
                if let Some(found) = find_first_key(child, target) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_first_key(child, target) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_duration() {
        assert_eq!(parse_duration_to_seconds("3:35"), 215);
        assert_eq!(parse_duration_to_seconds("1:01:05"), 3665);
        assert_eq!(format_seconds(244), "4:04");
        assert_eq!(format_seconds(3665), "1:01:05");
    }

    #[test]
    fn normalizes_music_responsive_track_with_artist_links() {
        let raw = json!({
            "musicResponsiveListItemRenderer": {
                "playlistItemData": { "videoId": "UoXllQoqEBY" },
                "flexColumns": [
                    {
                        "musicResponsiveListItemFlexColumnRenderer": {
                            "text": {
                                "runs": [{
                                    "text": "Test Song",
                                    "navigationEndpoint": {
                                        "watchEndpoint": {
                                            "videoId": "UoXllQoqEBY",
                                            "watchEndpointMusicSupportedConfigs": {
                                                "watchEndpointMusicConfig": {
                                                    "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"
                                                }
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    },
                    {
                        "musicResponsiveListItemFlexColumnRenderer": {
                            "text": {
                                "runs": [
                                    {
                                        "text": "Sơn Tùng M-TP",
                                        "navigationEndpoint": {
                                            "browseEndpoint": { "browseId": "UClyA28-01x4z60eWQ2ki9fQ" }
                                        }
                                    },
                                    { "text": " • " },
                                    { "text": "3:35" }
                                ]
                            }
                        }
                    }
                ]
            }
        });

        let track = normalize_track(&raw, "song").expect("track");
        assert_eq!(track.id, "UoXllQoqEBY");
        assert_eq!(track.title, "Test Song");
        assert_eq!(track.artist, "Sơn Tùng M-TP");
        assert_eq!(track.artist_id, "UClyA28-01x4z60eWQ2ki9fQ");
        assert_eq!(track.duration_seconds, 215);
        assert_eq!(track.kind, "song");
    }

    #[test]
    fn generates_nonempty_visitor_data() {
        let vd = generate_visitor_data();
        assert!(vd.len() > 12);
    }

    #[test]
    fn parses_player_adaptive_formats_and_filters_dubs() {
        let raw = json!({
            "videoDetails": {
                "title": "Test Track",
                "author": "Test Artist",
                "lengthSeconds": "215"
            },
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 140,
                        "url": "https://cdn.example.com/dub.m4a",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 129000,
                        "audioSampleRate": "44100",
                        "contentLength": "3400000",
                        "audioTrack": { "id": "es.4", "audioIsDefault": false }
                    },
                    {
                        "itag": 140,
                        "url": "https://cdn.example.com/orig.m4a",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 130000,
                        "audioSampleRate": "44100",
                        "contentLength": "3410000",
                        "audioTrack": { "id": "en.4", "audioIsDefault": true }
                    },
                    {
                        "itag": 251,
                        "url": "https://cdn.example.com/orig.webm",
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "averageBitrate": 160000,
                        "audioSampleRate": "48000",
                        "contentLength": "4100000"
                    }
                ]
            }
        });

        let media = parse_player_adaptive_formats(&raw, "UoXllQoqEBY", "TestUA").expect("media");
        assert_eq!(media.title, "Test Track");
        assert_eq!(media.artist, "Test Artist");
        assert_eq!(media.duration, 215);
        assert_eq!(media.audio_formats.len(), 2);
        assert_eq!(media.audio_formats[0].url, "https://cdn.example.com/orig.m4a");
        assert_eq!(media.audio_formats[0].filesize, 3410000);
        assert_eq!(media.audio_formats[1].acodec, "opus");
    }

    #[test]
    fn parses_master_hls_audio_playlist() {
        let m3u8 = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"233\",URI=\"https://cdn.example.com/low.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"234\",DEFAULT=YES,URI=\"https://cdn.example.com/med.m3u8\"\n";
        assert_eq!(
            parse_master_hls_audio(m3u8).as_deref(),
            Some("https://cdn.example.com/med.m3u8")
        );
    }

    #[test]
    fn detects_user_topics_accurately_without_short_token_false_positives() {
        let history = vec![
            SeedTrackInput {
                id: Some("1".into()),
                artist: Some("YOASOBI".into()),
                title: Some("アイドル".into()),
                album: None,
                play_count: Some(9),
            },
            SeedTrackInput {
                id: Some("2".into()),
                artist: Some("NewJeans".into()),
                title: Some("Super Shy".into()),
                album: None,
                play_count: Some(4),
            },
            SeedTrackInput {
                id: Some("3".into()),
                artist: Some("Avicii".into()),
                title: Some("Wake Me Up".into()),
                album: None,
                play_count: Some(1),
            },
        ];
        let likes = vec![SeedTrackInput {
            id: Some("4".into()),
            artist: Some("Sơn Tùng M-TP".into()),
            title: Some("Chúng Ta Của Hiện Tại".into()),
            album: None,
            play_count: None,
        }];
        let followed = vec![SeedArtistInput {
            id: Some("UC123456".into()),
            name: Some("BTS".into()),
        }];

        let topics = detect_user_topics(&history, &likes, &followed, &[], &["Anime OST".into()], &["edm".into()]);
        let ids: Vec<&str> = topics.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&"jpop"));
        assert!(ids.contains(&"kpop"));
        assert!(ids.contains(&"vpop"));
        assert!(!ids.contains(&"edm"));
        assert!(ids.contains(&"vibe_anime_ost"));
        // "Avicii" must not trigger K-Pop via "v" or "iu"
        assert!(!contains_keyword_token("lollipop", "pop"));
        assert!(!is_clean_music_track(
            &Track {
                id: "x".into(),
                title: "500K NHẠC LỘN XỘN".into(),
                artist: "DJ".into(),
                artists: vec![],
                artist_id: String::new(),
                artist_details: vec![],
                album: String::new(),
                album_id: String::new(),
                duration_seconds: 1800,
                duration_text: "30:00".into(),
                thumbnail: String::new(),
                high_res_thumbnail: String::new(),
                kind: "video".into(),
                is_explicit: false,
            },
            false
        ));
    }

    #[test]
    fn normalizes_artist_card_item() {
        let raw = json!({
            "musicTwoRowItemRenderer": {
                "title": { "runs": [{ "text": "YOASOBI" }] },
                "subtitle": { "runs": [{ "text": "Artist • 14M monthly audience" }] },
                "navigationEndpoint": {
                    "browseEndpoint": {
                        "browseId": "UCvpred03k_test123",
                        "browseEndpointContextSupportedConfigs": {
                            "browseEndpointContextMusicConfig": {
                                "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                            }
                        }
                    }
                },
                "thumbnailRenderer": {
                    "musicThumbnailRenderer": {
                        "thumbnail": {
                            "thumbnails": [
                                { "url": "https://lh3.googleusercontent.com/art=w226-h226", "width": 226 }
                            ]
                        }
                    }
                }
            }
        });
        let card = normalize_artist_item(&raw).expect("artist card");
        assert_eq!(card.id, "UCvpred03k_test123");
        assert_eq!(card.name, "YOASOBI");
        assert_eq!(card.subscribers, "14M monthly audience");
        assert!(card.thumbnail.contains("=w544-h544"));
    }

    #[test]
    fn parses_ios_hls_adts_segment_durations_and_urls() {
        let playlist = "\
#EXTM3U
#EXT-X-VERSION:3
#EXT-X-TARGETDURATION:6
#EXTINF:5.012,
https://manifest.googlevideo.com/api/manifest/hls_playlist/seg/0.ts
#EXTINF:4.988,
seg/1.ts
";
        let parsed = crate::sources::parse_hls_playlist_text(
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/index.m3u8",
            playlist,
        );
        assert!(!parsed.is_fmp4);
        assert!(parsed.init_url.is_none());
        assert_eq!(parsed.segment_urls.len(), 2);
        assert_eq!(
            parsed.segment_urls[1],
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/seg/1.ts"
        );
        assert!((parsed.segment_durations[0] - 5.012).abs() < 1e-6);
        assert!((parsed.segment_durations[1] - 4.988).abs() < 1e-6);
    }
}
