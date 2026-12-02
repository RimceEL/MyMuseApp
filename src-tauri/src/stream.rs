use crate::cache::{ClearCacheStats, DiskCacheStats, DiskLRUCache, TTLCache, TtlCacheStats};
use crate::config::{
    configure_background_command, AppConfig, DEFAULT_STREAM_TTL, MAX_AUDIO_CACHE_BYTES,
    MAX_M4A_REMUX_BYTES, PREFETCH_CONCURRENCY, PROGRESSIVE_CACHE_THRESHOLD_BYTES,
};
use crate::innertube::{InnertubeClient, TrackHint};
use crate::sources::{
    parse_hls_playlist_text, prepare_track_query, score_and_verify_match, ExternalSourceResolver,
};
use crate::updater::SidecarManager;
use crate::ytdlp::{AudioFormatInfo, ExtractErrorKind, ExtractedMedia, YtdlpRunner};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures::stream;
use regex::Regex;
use reqwest::Client;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{broadcast, watch, Mutex};
use tokio::time::timeout;
use url::Url;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HlsInfo {
    pub format_id: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub abr: u64,
    pub available_at_ms: u64,
    pub cache_filename: String,
    #[serde(skip_serializing)]
    pub seg_urls: Vec<String>,
    #[serde(skip_serializing)]
    pub init_url: Option<String>,
    #[serde(skip_serializing)]
    pub is_fmp4: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAudio {
    pub original_id: String,
    pub resolved_id: String,
    pub used_fallback: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: u64,
    pub thumbnail: String,
    pub format_id: String,
    pub ext: String,
    pub acodec: String,
    pub abr: u64,
    pub asr: u32,
    pub mime_type: String,
    pub total_size: u64,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub available_at_ms: u64,
    pub expires_at_ms: u64,
    pub cache_filename: String,
    pub hls: Option<HlsInfo>,
    #[serde(skip_serializing)]
    pub client_used: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamLogEntry {
    pub video_id: String,
    pub resolved_id: String,
    pub mode: String,
    pub codec: String,
    pub abr: u64,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStats {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub fast_hls_count: u64,
    pub fast_seek_bypass_count: u64,
    pub prefetched_count: u64,
    pub fallbacks_used: u64,
    pub bytes_streamed: u64,
    pub active_streams: usize,
    pub last_streams: Vec<StreamLogEntry>,
    pub prefetch_queue_length: usize,
    pub active_prefetches: usize,
    pub active_downloads: usize,
    pub worker_running: bool,
    pub resolved_cache: TtlCacheStats,
    pub audio_disk_cache: DiskCacheStats,
}

#[derive(Debug, Clone)]
pub struct CachedFileMeta {
    pub file_path: PathBuf,
    pub size: u64,
    pub etag: String,
    pub last_modified: String,
    pub mime_type: String,
    pub acodec: String,
    pub abr: u64,
    pub resolved_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchMode {
    Full,
    Resolve,
}

#[derive(Debug, Clone)]
struct PrefetchItem {
    video_id: String,
    preferred_codec: String,
    format_pref: String,
    hint: TrackHint,
    mode: PrefetchMode,
}

struct ProgressiveState {
    final_path: PathBuf,
    part_path: PathBuf,
    video_id: String,
    epoch: u64,
    is_bg_prefetch: bool,
    needs_remux: bool,
    remux_done: AtomicBool,
    total_size: AtomicU64,
    downloaded_bytes: AtomicU64,
    done: AtomicBool,
    cleaned_up: AtomicBool,
    abort_flag: AtomicBool,
    cancel_tx: watch::Sender<bool>,
    active_waiters: AtomicUsize,
    error: StdMutex<Option<String>>,
    progress_tx: watch::Sender<(u64, bool, Option<String>)>,
}

impl ProgressiveState {
    fn trigger_abort(&self) {
        self.abort_flag.store(true, Ordering::Release);
        self.cancel_tx.send_replace(true);
    }
}

struct ProgressiveConsumerGuard {
    state: Arc<ProgressiveState>,
}

impl Drop for ProgressiveConsumerGuard {
    fn drop(&mut self) {
        self.state.active_waiters.fetch_sub(1, Ordering::AcqRel);
        maybe_cleanup_progressive_artifacts(&self.state);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveStreamMode {
    None,
    Mse,
    Pcm { sample_rate: u32 },
}

#[derive(Debug, Clone)]
struct SidxSegment {
    byte_offset: u64,
    start_secs: f64,
}

#[derive(Debug, Clone)]
struct Mp4InitIndex {
    init_bytes: Bytes,
    head_bytes: Bytes,
    total_size: u64,
    duration_secs: f64,
    is_fmp4: bool,
    has_sidx: bool,
    sidx_end_offset: u64,
    segments: Vec<SidxSegment>,
}

struct LiveCancelGuard {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
    notifies: Vec<Arc<tokio::sync::Notify>>,
}

impl Drop for LiveCancelGuard {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancel_tx.send_replace(true);
        for n in &self.notifies {
            n.notify_waiters();
        }
    }
}

struct InflightResolveEntry {
    allow_ytdlp: bool,
    tx: broadcast::Sender<Result<ResolvedAudio, (u16, String)>>,
}

enum ActiveDownloadEntry {
    Batch(broadcast::Sender<Result<PathBuf, String>>),
    Progressive(Arc<ProgressiveState>),
}

#[derive(Default)]
struct TelemetryState {
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    fast_hls_count: AtomicU64,
    fast_seek_bypass_count: AtomicU64,
    prefetched_count: AtomicU64,
    fallbacks_used: AtomicU64,
    bytes_streamed: AtomicU64,
    active_streams: AtomicUsize,
    last_streams: StdMutex<VecDeque<StreamLogEntry>>,
}

impl TelemetryState {
    fn record_stream(&self, video_id: &str, resolved_id: &str, mode: &str, codec: &str, abr: u64) {
        let mut guard = self.last_streams.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_front(StreamLogEntry {
            video_id: video_id.to_string(),
            resolved_id: resolved_id.to_string(),
            mode: mode.to_string(),
            codec: codec.to_string(),
            abr,
            timestamp: now_ms(),
        });
        while guard.len() > 10 {
            guard.pop_back();
        }
    }
}

struct ActiveStreamGuard {
    telemetry: Arc<TelemetryState>,
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        self.telemetry.active_streams.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct StreamError {
    pub status: StatusCode,
    pub message: String,
}

impl StreamError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: msg.into(),
        }
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: msg.into(),
        }
    }
}

struct InflightResolveGuard<'a> {
    map: &'a StdMutex<HashMap<String, InflightResolveEntry>>,
    key: String,
    done: bool,
}

impl<'a> InflightResolveGuard<'a> {
    fn complete(mut self, res: &Result<ResolvedAudio, StreamError>) {
        self.done = true;
        let tx = {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key).map(|e| e.tx)
        };
        if let Some(tx) = tx {
            let payload = match res {
                Ok(r) => Ok(r.clone()),
                Err(e) => Err((e.status.as_u16(), e.message.clone())),
            };
            let _ = tx.send(payload);
        }
    }
}

impl Drop for InflightResolveGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
        }
    }
}

struct ActiveBatchGuard<'a> {
    map: &'a StdMutex<HashMap<PathBuf, ActiveDownloadEntry>>,
    key: PathBuf,
    done: bool,
}

impl<'a> ActiveBatchGuard<'a> {
    fn complete(mut self, res: &Result<PathBuf, String>) {
        self.done = true;
        let tx_opt = {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            match guard.remove(&self.key) {
                Some(ActiveDownloadEntry::Batch(tx)) => Some(tx),
                _ => None,
            }
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(res.clone());
        }
    }
}

impl Drop for ActiveBatchGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(guard.get(&self.key), Some(ActiveDownloadEntry::Batch(_))) {
                guard.remove(&self.key);
            }
        }
    }
}

pub struct StreamPipeline {
    cfg: Arc<AppConfig>,
    sidecars: Arc<SidecarManager>,
    ytdlp: Arc<YtdlpRunner>,
    innertube: Arc<InnertubeClient>,
    external_sources: Arc<ExternalSourceResolver>,
    http: Client,
    pub audio_disk_cache: Arc<DiskLRUCache>,
    resolved_cache: TTLCache<ResolvedAudio>,
    fallback_id_map: TTLCache<String>,
    verified_cache_meta: TTLCache<CachedFileMeta>,
    mp4_init_cache: TTLCache<Mp4InitIndex>,
    last_touch_at: StdMutex<HashMap<PathBuf, u64>>,
    inflight_resolves: StdMutex<HashMap<String, InflightResolveEntry>>,
    active_downloads: StdMutex<HashMap<PathBuf, ActiveDownloadEntry>>,
    prefetch_queue: StdMutex<VecDeque<PrefetchItem>>,
    prefetch_seen: StdMutex<HashSet<String>>,
    active_prefetches: AtomicUsize,
    foreground_epoch: AtomicU64,
    foreground_epoch_tx: watch::Sender<u64>,
    prefetch_epoch: Arc<AtomicU64>,
    prefetch_epoch_tx: watch::Sender<u64>,
    foreground_video: StdMutex<String>,
    telemetry: Arc<TelemetryState>,
}

impl StreamPipeline {
    pub fn new(
        cfg: Arc<AppConfig>,
        sidecars: Arc<SidecarManager>,
        ytdlp: Arc<YtdlpRunner>,
        innertube: Arc<InnertubeClient>,
    ) -> Arc<Self> {
        // Avoid setting a total body `.timeout()` on the shared streaming client:
        // reqwest `.timeout()` covers the entire response body transfer and aborts long streams.
        // Use HTTP/1.1 per stream so dropping a cancelled googlevideo.com chunk closes only its own
        // socket instead of causing HTTP/2 RST_STREAM head-of-line blocking on a shared edge host.
        let http = Client::builder()
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .tcp_nodelay(true)
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| Client::new());

        let audio_disk_cache = Arc::new(DiskLRUCache::new(
            cfg.audio_cache_dir.clone(),
            MAX_AUDIO_CACHE_BYTES,
        ));
        let (foreground_epoch_tx, _) = watch::channel(0u64);
        let (prefetch_epoch_tx, _) = watch::channel(0u64);
        let external_sources = Arc::new(ExternalSourceResolver::new(http.clone()));

        Arc::new(Self {
            cfg,
            sidecars,
            ytdlp,
            innertube,
            external_sources,
            http,
            audio_disk_cache,
            resolved_cache: TTLCache::new(120, DEFAULT_STREAM_TTL),
            fallback_id_map: TTLCache::new(200, Duration::from_secs(12 * 60 * 60)),
            verified_cache_meta: TTLCache::new(150, Duration::from_secs(6 * 60 * 60)),
            mp4_init_cache: TTLCache::new(12, Duration::from_secs(30 * 60)),
            last_touch_at: StdMutex::new(HashMap::new()),
            inflight_resolves: StdMutex::new(HashMap::new()),
            active_downloads: StdMutex::new(HashMap::new()),
            prefetch_queue: StdMutex::new(VecDeque::new()),
            prefetch_seen: StdMutex::new(HashSet::new()),
            active_prefetches: AtomicUsize::new(0),
            foreground_epoch: AtomicU64::new(0),
            foreground_epoch_tx,
            prefetch_epoch: Arc::new(AtomicU64::new(0)),
            prefetch_epoch_tx,
            foreground_video: StdMutex::new(String::new()),
            telemetry: Arc::new(TelemetryState::default()),
        })
    }

    pub async fn warm_up_sources(&self) {
        self.external_sources.warm_up().await;
    }

    fn record_foreground_video(&self, video_id: &str, bump_fg: bool) -> u64 {
        let mut guard = self
            .foreground_video
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if bump_fg || *guard != video_id {
            *guard = video_id.to_string();
            let fg = self.foreground_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            let pref = self.prefetch_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            self.foreground_epoch_tx.send_replace(fg);
            self.prefetch_epoch_tx.send_replace(pref);
            drop(guard);

            // Immediately abort any running background progressive prefetches so in-flight HTTP requests drop at once.
            {
                let active = self
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for entry in active.values() {
                    if let ActiveDownloadEntry::Progressive(st) = entry {
                        if st.is_bg_prefetch {
                            st.trigger_abort();
                        }
                    }
                }
            }

            // Cancel any queued background prefetch items for prior tracks so new track starts uncontested.
            let mut q = self
                .prefetch_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            q.retain(|item| item.video_id == video_id);
            drop(q);
            let mut seen = self
                .prefetch_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            seen.retain(|k| k.contains(&format!(":{video_id}:")));
            fg
        } else {
            self.foreground_epoch.load(Ordering::Acquire)
        }
    }

    fn is_download_abandoned(&self, my_epoch: u64, video_id: &str) -> bool {
        let cur_epoch = self.foreground_epoch.load(Ordering::Acquire);
        if cur_epoch == my_epoch {
            return false;
        }
        let guard = self
            .foreground_video
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.as_str() != video_id
    }

    fn is_progressive_abandoned(&self, st: &ProgressiveState) -> bool {
        if st.is_bg_prefetch {
            return self.prefetch_epoch.load(Ordering::Acquire) != st.epoch;
        }
        st.active_waiters.load(Ordering::Acquire) == 0
            && self.is_download_abandoned(st.epoch, &st.video_id)
    }

    pub async fn sanitize_legacy_m4a_cache(self: Arc<Self>) {
        let marker = self.cfg.audio_cache_dir.join(".m4a_sanitized_v1");
        if tokio::fs::metadata(&marker).await.is_ok() {
            return;
        }
        let Some(ffmpeg_path) = self.sidecars.binaries.read().await.ffmpeg_path.clone() else {
            return;
        };
        let dir = self.cfg.audio_cache_dir.clone();
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".m4a") || name.ends_with(".part") {
                continue;
            }
            let p_check = path.clone();
            let is_frag = tokio::task::spawn_blocking(move || is_fragmented_mp4(&p_check))
                .await
                .unwrap_or(false);
            if !is_frag {
                continue;
            }
            let tmp_out = path.with_extension("fix.m4a");
            if remux_to_faststart_m4a(&ffmpeg_path, &path, &tmp_out)
                .await
                .is_ok()
            {
                let _ = tokio::fs::rename(&tmp_out, &path).await;
            } else {
                let _ = tokio::fs::remove_file(&tmp_out).await;
            }
        }
        let _ = tokio::fs::write(marker, b"ok").await;
    }

    pub async fn resolve_audio(
        self: &Arc<Self>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        force_refresh: bool,
    ) -> Result<ResolvedAudio, StreamError> {
        self.resolve_audio_internal(
            video_id,
            preferred_codec,
            format_pref,
            hint,
            force_refresh,
            false,
            &[],
            true,
        )
        .await
    }

    pub async fn resolve_audio_with_opts(
        self: &Arc<Self>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        force_refresh: bool,
        bypass_fast_extract: bool,
    ) -> Result<ResolvedAudio, StreamError> {
        self.resolve_audio_internal(
            video_id,
            preferred_codec,
            format_pref,
            hint,
            force_refresh,
            bypass_fast_extract,
            &[],
            true,
        )
        .await
    }

    async fn resolve_audio_fast_only(
        self: &Arc<Self>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
    ) -> Result<ResolvedAudio, StreamError> {
        self.resolve_audio_internal(
            video_id,
            preferred_codec,
            format_pref,
            hint,
            false,
            false,
            &[],
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_audio_internal(
        self: &Arc<Self>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        force_refresh: bool,
        bypass_fast_extract: bool,
        excluded_clients: &[&str],
        allow_ytdlp: bool,
    ) -> Result<ResolvedAudio, StreamError> {
        if !is_valid_video_id(video_id) {
            return Err(StreamError::bad_request("Invalid videoId"));
        }

        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        let cache_key = format!("{video_id}:{preferred_codec}:{mode_bucket}");
        if !force_refresh {
            if let Some(cached) = self.resolved_cache.get(&cache_key) {
                if now_ms() < cached.expires_at_ms {
                    return Ok(cached);
                }
            }
        }

        for _ in 0..3 {
            if !force_refresh {
                if let Some(cached) = self.resolved_cache.get(&cache_key) {
                    if now_ms() < cached.expires_at_ms {
                        return Ok(cached);
                    }
                }
            }

            let mut rx_opt: Option<(bool, broadcast::Receiver<Result<ResolvedAudio, (u16, String)>>)> =
                None;
            {
                let mut guard = self
                    .inflight_resolves
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get(&cache_key) {
                    rx_opt = Some((entry.allow_ytdlp, entry.tx.subscribe()));
                } else {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(cache_key.clone(), InflightResolveEntry { allow_ytdlp, tx });
                }
            }
            if let Some((in_flight_allows_ytdlp, mut rx)) = rx_opt {
                match rx.recv().await {
                    Ok(Ok(resolved)) => return Ok(resolved),
                    Ok(Err((code, msg))) => {
                        // A fast-only pre-resolve (pointerdown) must never block foreground yt-dlp fallback
                        if allow_ytdlp && !in_flight_allows_ytdlp {
                            continue;
                        }
                        return Err(StreamError {
                            status: StatusCode::from_u16(code)
                                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                            message: msg,
                        });
                    }
                    // If the original caller cancelled/dropped mid-resolve, take over cleanly
                    Err(_) => continue,
                }
            }

            let inflight_guard = InflightResolveGuard {
                map: &self.inflight_resolves,
                key: cache_key.clone(),
                done: false,
            };
            let res = self
                .resolve_audio_uncached(
                    video_id,
                    preferred_codec,
                    format_pref,
                    hint,
                    &cache_key,
                    bypass_fast_extract,
                    excluded_clients,
                    allow_ytdlp,
                )
                .await;
            inflight_guard.complete(&res);
            self.process_prefetch_queue();
            return res;
        }

        Err(StreamError::internal("Resolve waiter dropped"))
    }

    async fn refresh_after_403(
        self: &Arc<Self>,
        current: &ResolvedAudio,
        failed_clients: &mut Vec<String>,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
    ) -> Result<ResolvedAudio, StreamError> {
        self.refresh_after_403_opts(
            current,
            failed_clients,
            preferred_codec,
            format_pref,
            hint,
            true,
        )
        .await
    }

    async fn refresh_after_403_opts(
        self: &Arc<Self>,
        current: &ResolvedAudio,
        failed_clients: &mut Vec<String>,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        penalize_client: bool,
    ) -> Result<ResolvedAudio, StreamError> {
        if penalize_client {
            self.innertube.mark_client_download_403(&current.client_used);
            self.external_sources.mark_source_error(&current.client_used);
        }
        if !current.client_used.is_empty() && !failed_clients.contains(&current.client_used) {
            failed_clients.push(current.client_used.clone());
        }
        // Mid-stream 403 (~900KB PO-Token gate) affects both ios and android adaptive URLs:
        // skip the guaranteed-403 android retry and go straight to fast external / yt-dlp without poisoning client health.
        let bypass_fast = !penalize_client
            || current.client_used == "ytdlp"
            || is_external_source(&current.client_used)
            || current.client_used == "innertube_alt"
            || current.client_used.is_empty();
        let excl: Vec<&str> = failed_clients.iter().map(String::as_str).collect();
        self.resolve_audio_internal(
            &current.original_id,
            preferred_codec,
            format_pref,
            hint,
            true,
            bypass_fast,
            &excl,
            true,
        )
        .await
    }

    pub async fn get_cached_track_info(
        self: &Arc<Self>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
    ) -> Result<ResolvedAudio, StreamError> {
        if !is_valid_video_id(video_id) {
            return Err(StreamError::bad_request("Invalid videoId"));
        }

        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        let cache_key = format!("{video_id}:{preferred_codec}:{mode_bucket}");
        if let Some(cached) = self.resolved_cache.get(&cache_key) {
            if now_ms() < cached.expires_at_ms {
                return Ok(cached);
            }
        }

        if let Some(hit) = self.find_disk_cached_by_video_id(video_id, preferred_codec, format_pref) {
            let ext = if hit.mime_type.contains("webm") {
                "webm"
            } else {
                "m4a"
            };
            return Ok(ResolvedAudio {
                original_id: video_id.to_string(),
                resolved_id: hit.resolved_id,
                used_fallback: false,
                title: hint.title.clone().unwrap_or_default(),
                artist: hint.artist.clone().unwrap_or_default(),
                album: String::new(),
                duration: hint.duration_seconds.unwrap_or(0),
                thumbnail: String::new(),
                format_id: String::new(),
                ext: ext.to_string(),
                acodec: hit.acodec,
                abr: hit.abr,
                asr: 48000,
                mime_type: hit.mime_type,
                total_size: hit.size,
                url: String::new(),
                headers: HashMap::new(),
                available_at_ms: 0,
                expires_at_ms: 0,
                cache_filename: String::new(),
                hls: None,
                client_used: String::new(),
            });
        }

        self.resolve_audio(video_id, preferred_codec, format_pref, hint, false)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_audio_uncached(
        &self,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        cache_key: &str,
        bypass_fast_extract: bool,
        excluded_clients: &[&str],
        allow_ytdlp: bool,
    ) -> Result<ResolvedAudio, StreamError> {
        let (data, resolved_id, used_fallback) = self
            .extract_with_fallback(
                video_id,
                preferred_codec,
                format_pref,
                hint,
                bypass_fast_extract,
                excluded_clients,
                allow_ytdlp,
            )
            .await?;
        let client_used = data.client_used.clone();
        let (direct, hls) =
            pick_audio_formats_for_mode(&data.audio_formats, preferred_codec, format_pref);
        let primary = direct
            .clone()
            .or_else(|| hls.clone())
            .ok_or_else(|| StreamError::not_found("No playable audio formats available"))?;

        let available_at_ms = if primary.available_at > 0 {
            primary.available_at * 1000
        } else {
            0
        };

        let fallback_ext = if primary.acodec.contains("flac") {
            "flac"
        } else if primary.acodec.contains("pcm") || primary.ext == "wav" {
            "wav"
        } else if primary.acodec.contains("mp3") || primary.ext == "mp3" {
            "mp3"
        } else if primary.acodec.contains("opus") {
            "webm"
        } else {
            "m4a"
        };
        let ext = sanitize_token(
            if primary.ext.is_empty() {
                fallback_ext
            } else {
                &primary.ext
            },
            "webm",
        );

        let mut total_size = primary.filesize;
        if total_size == 0 && primary.protocol != "m3u8_native" {
            total_size = if primary.filesize_approx > 0 {
                primary.filesize_approx
            } else {
                extract_clen_from_url(&primary.url)
            };
        }

        let ttl = compute_expiry_duration(&primary.url);
        let expires_at_ms = now_ms() + ttl.as_millis() as u64;
        let abr = if primary.abr > 0.0 {
            primary.abr.round() as u64
        } else {
            128
        };

        let resolved = ResolvedAudio {
            original_id: video_id.to_string(),
            resolved_id: resolved_id.clone(),
            used_fallback,
            title: data.title,
            artist: data.artist,
            album: data.album,
            duration: data.duration,
            thumbnail: data.thumbnail,
            format_id: primary.format_id.clone(),
            ext: ext.clone(),
            acodec: primary.acodec.clone(),
            abr,
            asr: if primary.asr > 0 { primary.asr } else { 48000 },
            mime_type: get_mime_type(&ext, &primary.acodec),
            total_size,
            url: primary.url,
            headers: primary.http_headers,
            available_at_ms,
            expires_at_ms,
            cache_filename: build_cache_filename(
                video_id,
                &resolved_id,
                &client_used,
                &primary.format_id,
                &ext,
            ),
            hls: hls.map(|h| HlsInfo {
                format_id: h.format_id.clone(),
                url: h.url,
                headers: h.http_headers,
                abr: if h.abr > 0.0 { h.abr.round() as u64 } else { 132 },
                available_at_ms: if h.available_at > 0 {
                    h.available_at * 1000
                } else {
                    0
                },
                cache_filename: build_cache_filename(
                    video_id,
                    &resolved_id,
                    &client_used,
                    &h.format_id,
                    "m4a",
                ),
                seg_urls: h.hls_segments,
                init_url: h.hls_init_url,
                is_fmp4: h.hls_is_fmp4,
            }),
            client_used,
        };

        self.resolved_cache
            .set_with_ttl(cache_key.to_string(), resolved.clone(), ttl);
        Ok(resolved)
    }

    #[allow(clippy::too_many_arguments)]
    async fn extract_with_fallback(
        &self,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        bypass_fast_extract: bool,
        excluded_clients: &[&str],
        allow_ytdlp: bool,
    ) -> Result<(ExtractedMedia, String, bool), StreamError> {
        let mapped_id = self
            .fallback_id_map
            .get(video_id)
            .unwrap_or_else(|| video_id.to_string());

        // Tier 1: Pure-Rust Innertube extraction (~180-300ms) for both AAC & Opus
        if !bypass_fast_extract {
            if let Some(fast_data) = self
                .innertube
                .try_fast_innertube_extract_excluding(&mapped_id, preferred_codec, excluded_clients)
                .await
            {
                let resolved_id = if fast_data.id.is_empty() {
                    mapped_id.clone()
                } else {
                    fast_data.id.clone()
                };
                return Ok((fast_data, resolved_id, mapped_id != video_id));
            }
        }

        if !allow_ytdlp {
            return Err(StreamError::not_found("Fast extraction unavailable"));
        }

        // Tier 2: Fast multi-source high-quality & lossless fallbacks (Audius, Archive FLAC,
        // SoundCloud, Pure-Rust InnerTube Alt-Track, Bandcamp) prioritized before slow yt-dlp.
        if let Some((ext_data, ext_resolved_id)) = self
            .external_sources
            .resolve_best_fast_fallback(
                &self.innertube,
                video_id,
                preferred_codec,
                format_pref,
                hint,
                excluded_clients,
            )
            .await
        {
            if ext_data.client_used == "innertube_alt" && ext_resolved_id != video_id {
                self.fallback_id_map
                    .set(video_id.to_string(), ext_resolved_id.clone());
            }
            self.telemetry.fallbacks_used.fetch_add(1, Ordering::Relaxed);
            return Ok((ext_data, ext_resolved_id, true));
        }

        // Tier 3: Last-resort yt-dlp extraction + strict YouTube fallback candidates
        match self.ytdlp.extract(&mapped_id).await {
            Ok(data) => {
                let resolved_id = if data.id.is_empty() {
                    mapped_id.clone()
                } else {
                    data.id.clone()
                };
                Ok((data, resolved_id, mapped_id != video_id))
            }
            Err(err) => {
                if err.kind != ExtractErrorKind::LoginRequired
                    && err.kind != ExtractErrorKind::Unavailable
                {
                    return Err(StreamError::internal(err.message));
                }

                let mut search_hint = hint.clone();
                if search_hint.title.as_deref().unwrap_or("").is_empty() {
                    if let Some(meta) = self.innertube.get_track_metadata(video_id).await {
                        search_hint = meta;
                    }
                }

                let raw_candidates = self
                    .innertube
                    .find_fallback_candidates(video_id, &search_hint)
                    .await;
                let parsed_q = prepare_track_query(&search_hint);
                let mut candidates = raw_candidates.clone();
                if !parsed_q.title_tokens.is_empty() {
                    let strict: Vec<_> = raw_candidates
                        .into_iter()
                        .filter(|t| {
                            score_and_verify_match(
                                &parsed_q,
                                &t.title,
                                &t.artist,
                                "",
                                t.duration_seconds,
                                true,
                            )
                            .is_some()
                        })
                        .collect();
                    if !strict.is_empty() {
                        candidates = strict;
                    }
                }
                for candidate in candidates {
                    if let Ok(data) = self.ytdlp.extract(&candidate.id).await {
                        self.fallback_id_map
                            .set(video_id.to_string(), candidate.id.clone());
                        self.telemetry.fallbacks_used.fetch_add(1, Ordering::Relaxed);
                        let resolved_id = if data.id.is_empty() {
                            candidate.id
                        } else {
                            data.id.clone()
                        };
                        return Ok((data, resolved_id, true));
                    }
                }
                Err(StreamError::internal(err.message))
            }
        }
    }

    pub fn find_disk_cached_by_video_id(
        &self,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
    ) -> Option<CachedFileMeta> {
        let resolved_id = self
            .fallback_id_map
            .get(video_id)
            .unwrap_or_else(|| video_id.to_string());

        let opus_candidates = [
            (format!("{resolved_id}_774.webm"), "audio/webm", "opus", 256u64),
            (format!("{resolved_id}_251.webm"), "audio/webm", "opus", 160u64),
            (format!("{resolved_id}_251-drc.webm"), "audio/webm", "opus", 150u64),
            (format!("{resolved_id}_250.webm"), "audio/webm", "opus", 70u64),
        ];
        let aac_candidates = [
            (format!("{resolved_id}_141.m4a"), "audio/mp4", "mp4a.40.2", 256u64),
            (format!("{resolved_id}_235.m4a"), "audio/mp4", "aac", 256u64),
            (format!("{resolved_id}_234.m4a"), "audio/mp4", "aac", 132u64),
            (format!("{resolved_id}_140.m4a"), "audio/mp4", "mp4a.40.2", 130u64),
            (format!("{resolved_id}_140-drc.m4a"), "audio/mp4", "mp4a.40.2", 128u64),
            (format!("{resolved_id}_233.m4a"), "audio/mp4", "aac", 48u64),
        ];

        let ext_high = [
            (format!("{video_id}_ext_audius_lossless_flac.flac"), "audio/flac", "flac", 1000u64),
            (format!("{video_id}_ext_audius_lossless_wav.wav"), "audio/wav", "pcm_s16le", 1411u64),
            (format!("{video_id}_ext_archive_flac.flac"), "audio/flac", "flac", 950u64),
            (format!("{video_id}_ext_audius_mp3_320.mp3"), "audio/mpeg", "mp3", 320u64),
        ];
        let ext_fast = [
            (format!("{video_id}_ext_soundcloud_aac_160k.m4a"), "audio/mp4", "mp4a.40.2", 160u64),
            (format!("{video_id}_ext_soundcloud_mp3.mp3"), "audio/mpeg", "mp3", 128u64),
            (format!("{video_id}_ext_bandcamp_mp3_128.mp3"), "audio/mpeg", "mp3", 128u64),
            (format!("{video_id}_ext_soundcloud_aac_96k.m4a"), "audio/mp4", "mp4a.40.2", 96u64),
        ];

        let yt_ordered: Vec<&(String, &str, &str, u64)> = match format_pref {
            "opus" => opus_candidates.iter().collect(),
            "aac" => aac_candidates.iter().collect(),
            _ if preferred_codec == "aac" => {
                aac_candidates.iter().chain(opus_candidates.iter()).collect()
            }
            _ => opus_candidates.iter().chain(aac_candidates.iter()).collect(),
        };

        let ordered: Vec<&(String, &str, &str, u64)> = if format_pref == "turbo" {
            yt_ordered
                .into_iter()
                .chain(ext_fast.iter())
                .chain(ext_high.iter())
                .collect()
        } else {
            yt_ordered
                .into_iter()
                .chain(ext_high.iter())
                .chain(ext_fast.iter())
                .collect()
        };

        let fallback_resolved = format!("ext_{video_id}");
        for (filename, mime, acodec, abr) in ordered {
            let path = self.audio_disk_cache.file_path(filename);
            let rid = if filename.contains("_ext_") {
                fallback_resolved.as_str()
            } else {
                resolved_id.as_str()
            };
            if let Some(meta) = self.inspect_verified_disk_file(&path, mime, acodec, *abr, rid) {
                return Some(meta);
            }
        }
        None
    }

    fn find_existing_cached_file(
        &self,
        resolved: &ResolvedAudio,
        format_pref: &str,
    ) -> Option<CachedFileMeta> {
        let mut candidates: Vec<(PathBuf, String, String, u64)> = vec![(
            self.audio_disk_cache.file_path(&resolved.cache_filename),
            resolved.mime_type.clone(),
            resolved.acodec.clone(),
            resolved.abr,
        )];

        if let Some(hls) = &resolved.hls {
            candidates.push((
                self.audio_disk_cache.file_path(&hls.cache_filename),
                "audio/mp4".to_string(),
                "aac".to_string(),
                hls.abr,
            ));
        }

        if format_pref == "auto" || format_pref == "turbo" {
            for (fname, mime, codec, abr) in [
                (format!("{}_141.m4a", resolved.resolved_id), "audio/mp4", "mp4a.40.2", 256),
                (format!("{}_251.webm", resolved.resolved_id), "audio/webm", "opus", 160),
                (format!("{}_234.m4a", resolved.resolved_id), "audio/mp4", "aac", 132),
                (format!("{}_140.m4a", resolved.resolved_id), "audio/mp4", "mp4a.40.2", 130),
            ] {
                candidates.push((
                    self.audio_disk_cache.file_path(&fname),
                    mime.to_string(),
                    codec.to_string(),
                    abr,
                ));
            }
        }

        for (path, mime, acodec, abr) in candidates {
            if let Some(meta) =
                self.inspect_verified_disk_file(&path, &mime, &acodec, abr, &resolved.resolved_id)
            {
                return Some(meta);
            }
        }
        None
    }

    pub fn inspect_verified_disk_file(
        &self,
        file_path: &Path,
        mime_type: &str,
        acodec: &str,
        abr: u64,
        resolved_id: &str,
    ) -> Option<CachedFileMeta> {
        let key = file_path.to_string_lossy().to_string();
        if let Some(cached) = self.verified_cache_meta.get(&key) {
            if file_path.exists() {
                return Some(cached);
            }
        }

        let st = std::fs::metadata(file_path).ok()?;
        if !st.is_file() || st.len() == 0 {
            return None;
        }
        if file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("m4a"))
            && is_fragmented_mp4(file_path)
        {
            return None;
        }

        let mtime = st.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let mtime_ms = mtime
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let size = st.len();
        let meta = CachedFileMeta {
            file_path: file_path.to_path_buf(),
            size,
            etag: format!("\"{size:x}-{mtime_ms:x}\""),
            last_modified: httpdate::fmt_http_date(mtime),
            mime_type: mime_type.to_string(),
            acodec: acodec.to_string(),
            abr,
            resolved_id: resolved_id.to_string(),
        };
        self.verified_cache_meta.set(key, meta.clone());
        Some(meta)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_audio(
        self: &Arc<Self>,
        method: &Method,
        req_headers: &HeaderMap,
        video_id: &str,
        format_pref: &str,
        hint: &TrackHint,
        force_reload: bool,
        mse_mode: bool,
        pcm_mode: bool,
        pcm_sample_rate: Option<u32>,
        seek_seconds: u64,
    ) -> Result<Response, StreamError> {
        let ua = req_headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let range_hdr = req_headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok());
        let preferred_codec = detect_preferred_codec(format_pref, ua);
        let live_requested = mse_mode || pcm_mode;
        let target_pcm_sr = pcm_sample_rate.unwrap_or(48_000).clamp(8_000, 192_000);

        let fg_epoch = if *method == Method::GET {
            self.record_foreground_video(video_id, force_reload || live_requested)
        } else {
            self.foreground_epoch.load(Ordering::Acquire)
        };

        // 1. Instant disk cache hit before invoking extractor
        if !force_reload {
            if let Some(hit) = self.find_disk_cached_by_video_id(video_id, preferred_codec, format_pref)
            {
                if pcm_mode && *method == Method::GET && cached_needs_pcm(&hit.mime_type) {
                    if let Some(ref ff) = self.sidecars.binaries.read().await.ffmpeg_path.clone() {
                        if let Ok(resp) = self
                            .stream_cached_file_pcm(
                                ff,
                                &hit,
                                video_id,
                                seek_seconds,
                                target_pcm_sr,
                                fg_epoch,
                            )
                            .await
                        {
                            return Ok(resp);
                        }
                    }
                }
                if live_requested {
                    return Ok(mode_hint_response("native-cache"));
                }
                self.telemetry.cache_hits.fetch_add(1, Ordering::Relaxed);
                self.telemetry.record_stream(
                    video_id,
                    &hit.resolved_id,
                    "cache-hit",
                    &hit.acodec,
                    hit.abr,
                );
                return Ok(self.serve_cached_file(method, range_hdr, &hit, "cache-hit").await);
            }
        }

        // 2. Resolve audio metadata & stream URLs (fast Innertube -> fast external -> yt-dlp)
        let resolved = self
            .resolve_audio(video_id, preferred_codec, format_pref, hint, force_reload)
            .await?;

        if !force_reload {
            if let Some(hit) = self.find_existing_cached_file(&resolved, format_pref) {
                if pcm_mode && *method == Method::GET && cached_needs_pcm(&hit.mime_type) {
                    if let Some(ref ff) = self.sidecars.binaries.read().await.ffmpeg_path.clone() {
                        if let Ok(resp) = self
                            .stream_cached_file_pcm(
                                ff,
                                &hit,
                                video_id,
                                seek_seconds,
                                target_pcm_sr,
                                fg_epoch,
                            )
                            .await
                        {
                            return Ok(resp);
                        }
                    }
                }
                if live_requested {
                    return Ok(mode_hint_response("native-cache"));
                }
                self.telemetry.cache_hits.fetch_add(1, Ordering::Relaxed);
                self.telemetry.record_stream(
                    video_id,
                    &resolved.resolved_id,
                    "cache-hit",
                    &hit.acodec,
                    hit.abr,
                );
                return Ok(self.serve_cached_file(method, range_hdr, &hit, "cache-hit").await);
            }
        }

        self.telemetry.cache_misses.fetch_add(1, Ordering::Relaxed);

        let ffmpeg_path = self.sidecars.binaries.read().await.ffmpeg_path.clone();
        let ffmpeg_available = ffmpeg_path.is_some();
        let use_fast_hls =
            should_use_fast_hls(&resolved, format_pref, preferred_codec, ffmpeg_available);
        let live_mode = if pcm_mode {
            if ffmpeg_available {
                LiveStreamMode::Pcm {
                    sample_rate: target_pcm_sr,
                }
            } else {
                LiveStreamMode::None
            }
        } else if mse_mode {
            LiveStreamMode::Mse
        } else {
            LiveStreamMode::None
        };

        // 2b. Stateless live streaming (PCM AudioWorklet on AppleWebKit, MSE on Chromium/other)
        if live_requested && *method == Method::GET {
            if !use_fast_hls && resolved.ext == "m4a" && live_mode != LiveStreamMode::None {
                return self
                    .stream_chunked_fmp4_live(
                        &resolved,
                        video_id,
                        preferred_codec,
                        format_pref,
                        hint,
                        seek_seconds,
                        fg_epoch,
                        live_mode,
                        ffmpeg_path.as_deref(),
                    )
                    .await;
            }

            if !use_fast_hls && is_pipe_decodable_ext(&resolved.ext) {
                if let LiveStreamMode::Pcm { sample_rate } = live_mode {
                    if let Some(ref ff) = ffmpeg_path {
                        if let Ok(resp) = self
                            .stream_upstream_audio_pcm(
                                &resolved,
                                ff,
                                video_id,
                                preferred_codec,
                                format_pref,
                                hint,
                                seek_seconds,
                                sample_rate,
                                fg_epoch,
                            )
                            .await
                        {
                            return Ok(resp);
                        }
                    }
                }
            }

            // For normal-length tracks (<= 25 min), skip live HLS transcoding and go straight
            // to fast-hls-remux (~500ms full parallel download + disk cache -> 0ms instant replay).
            if use_fast_hls && resolved.duration > 1500 && live_mode != LiveStreamMode::None {
                if let Some(ref ff) = ffmpeg_path {
                    if let Ok(resp) = self
                        .stream_hls_live(&resolved, ff, video_id, fg_epoch, live_mode)
                        .await
                    {
                        return Ok(resp);
                    }
                }
            }

            return Ok(mode_hint_response("native-stream"));
        }

        // 3. Fast-path HLS + faststart remux (non-MSE fallback for <= 25 min tracks)
        if use_fast_hls && (resolved.duration == 0 || resolved.duration <= 1500) {
            let fg_cancel = CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);
            if let Ok(hls_path) = self
                .download_fast_hls_to_cache(&resolved, Some(fg_cancel), false)
                .await
            {
                let abr = resolved.hls.as_ref().map(|h| h.abr).unwrap_or(132);
                if let Some(meta) = self.inspect_verified_disk_file(
                    &hls_path,
                    "audio/mp4",
                    "aac",
                    abr,
                    &resolved.resolved_id,
                ) {
                    let mode_label = if format_pref == "turbo" {
                        "turbo-hls"
                    } else {
                        "fast-hls-remux"
                    };
                    self.telemetry.record_stream(
                        video_id,
                        &resolved.resolved_id,
                        mode_label,
                        "aac",
                        abr,
                    );
                    return Ok(self
                        .serve_cached_file(method, range_hdr, &meta, mode_label)
                        .await);
                }
            }
        }

        // 4. Direct M4A -> parallel in-memory download + faststart remux (<= 12MB non-MSE fallback)
        if ffmpeg_available
            && resolved.ext == "m4a"
            && resolved.total_size > 0
            && resolved.total_size <= MAX_M4A_REMUX_BYTES
        {
            let fg_cancel = CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);
            if let Ok(m4a_path) = self
                .download_and_remux_m4a(&resolved, preferred_codec, format_pref, hint, Some(fg_cancel))
                .await
            {
                if let Some(meta) = self.inspect_verified_disk_file(
                    &m4a_path,
                    &resolved.mime_type,
                    &resolved.acodec,
                    resolved.abr,
                    &resolved.resolved_id,
                ) {
                    self.telemetry.record_stream(
                        video_id,
                        &resolved.resolved_id,
                        "faststart-m4a",
                        &resolved.acodec,
                        resolved.abr,
                    );
                    return Ok(self
                        .serve_cached_file(method, range_hdr, &meta, "faststart-m4a")
                        .await);
                }
            }
        }

        // 5. Stateless Direct Range Proxy Pipeline (WebM/Opus, >12MB M4A non-MSE, long mixes, or unknown size)
        //    Background disk caching runs independently after playback stabilizes so track switches never stall.
        let (start, end_opt) = if resolved.total_size > 0 {
            match parse_byte_range(range_hdr, resolved.total_size) {
                ByteRange::Invalid => {
                    return Ok((
                        StatusCode::RANGE_NOT_SATISFIABLE,
                        [(
                            header::CONTENT_RANGE,
                            format!("bytes */{}", resolved.total_size),
                        )],
                    )
                        .into_response());
                }
                ByteRange::Ok { start, end, .. } => (start, Some(end)),
            }
        } else {
            (0, None)
        };

        self.serve_direct_upstream_range(
            method,
            range_hdr,
            &resolved,
            start,
            end_opt,
            video_id,
            preferred_codec,
            format_pref,
            hint,
            "direct-range-proxy",
            fg_epoch,
        )
        .await
    }

    async fn serve_cached_file(
        &self,
        method: &Method,
        range_hdr: Option<&str>,
        meta: &CachedFileMeta,
        mode_label: &str,
    ) -> Response {
        let total_size = if meta.size > 0 {
            meta.size
        } else {
            match tokio::fs::metadata(&meta.file_path).await {
                Ok(m) => m.len(),
                Err(_) => return StatusCode::NOT_FOUND.into_response(),
            }
        };

        let (is_range, start, end) = match parse_byte_range(range_hdr, total_size) {
            ByteRange::Invalid => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{total_size}"))],
                )
                    .into_response();
            }
            ByteRange::Ok {
                is_range,
                start,
                end,
            } => (is_range, start, end),
        };

        self.maybe_touch_disk_cache(&meta.file_path);

        let content_len = end - start + 1;
        let mut headers = HeaderMap::new();
        set_header(&mut headers, header::CONTENT_TYPE, &meta.mime_type);
        set_header(&mut headers, header::ACCEPT_RANGES, "bytes");
        set_header(&mut headers, header::CACHE_CONTROL, "public, max-age=86400");
        set_header(&mut headers, header::ETAG, &meta.etag);
        set_header(&mut headers, header::LAST_MODIFIED, &meta.last_modified);
        set_header(&mut headers, header::CONTENT_LENGTH, &content_len.to_string());
        set_custom_header(&mut headers, "x-mymuse-pipeline", mode_label);
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("{} {}kbps", meta.acodec, meta.abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &meta.resolved_id);

        let status = if is_range {
            set_header(
                &mut headers,
                header::CONTENT_RANGE,
                &format!("bytes {start}-{end}/{total_size}"),
            );
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };

        if *method == Method::HEAD {
            return (status, headers, Body::empty()).into_response();
        }

        let Ok(mut file) = tokio::fs::File::open(&meta.file_path).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }

        self.telemetry.active_streams.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveStreamGuard {
            telemetry: self.telemetry.clone(),
        };
        let limited = AsyncReadExt::take(file, content_len);
        let reader_stream = tokio_util::io::ReaderStream::with_capacity(limited, 256 * 1024);
        let telemetry = self.telemetry.clone();
        let tracked = stream::unfold((reader_stream, guard), move |(mut rs, guard)| {
            let telemetry = telemetry.clone();
            async move {
                use futures::StreamExt;
                match rs.next().await {
                    Some(Ok(bytes)) => {
                        telemetry
                            .bytes_streamed
                            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        Some((Ok::<Bytes, std::io::Error>(bytes), (rs, guard)))
                    }
                    Some(Err(e)) => Some((Err(e), (rs, guard))),
                    None => {
                        drop(guard);
                        None
                    }
                }
            }
        });

        (status, headers, Body::from_stream(tracked)).into_response()
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_direct_upstream_range(
        self: &Arc<Self>,
        method: &Method,
        raw_range_hdr: Option<&str>,
        resolved: &ResolvedAudio,
        start: u64,
        end_opt: Option<u64>,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        mode_label: &str,
        fg_epoch: u64,
    ) -> Result<Response, StreamError> {
        let range_str = match end_opt {
            Some(end) => format!("bytes={start}-{end}"),
            None => raw_range_hdr.unwrap_or("bytes=0-").to_string(),
        };

        let mut active = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        let mut upstream = self
            .fetch_upstream_with_retry(&active, Some(&range_str))
            .await?;

        for _ in 0..2 {
            if upstream.status().as_u16() != 403 {
                break;
            }
            active = self
                .refresh_after_403(&active, &mut failed_clients, preferred_codec, format_pref, hint)
                .await?;
            upstream = self
                .fetch_upstream_with_retry(&active, Some(&range_str))
                .await?;
        }

        if !upstream.status().is_success() {
            return Ok((
                StatusCode::BAD_GATEWAY,
                format!("Upstream audio returned HTTP {}", upstream.status()),
            )
                .into_response());
        }

        let status = if upstream.status().as_u16() == 206 {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };

        let mut headers = HeaderMap::new();
        set_header(&mut headers, header::CONTENT_TYPE, &active.mime_type);
        set_header(&mut headers, header::ACCEPT_RANGES, "bytes");
        set_header(&mut headers, header::CACHE_CONTROL, "no-store");
        set_custom_header(&mut headers, "x-mymuse-pipeline", mode_label);
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("{} {}kbps", active.acodec, active.abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &active.resolved_id);
        if !active.client_used.is_empty() {
            set_custom_header(&mut headers, "x-mymuse-source", &active.client_used);
        }

        let cr_hdr = upstream.headers().get(header::CONTENT_RANGE).cloned();
        if let Some(ref cr) = cr_hdr {
            headers.insert(header::CONTENT_RANGE, cr.clone());
        }
        if let Some(cl) = upstream.headers().get(header::CONTENT_LENGTH) {
            headers.insert(header::CONTENT_LENGTH, cl.clone());
        }

        let (initial_cursor, expected_end) = cr_hdr
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_bounds)
            .map(|(s, e)| (s, Some(e)))
            .unwrap_or((start, end_opt));
        let accepts_ranges = status == StatusCode::PARTIAL_CONTENT
            || upstream
                .headers()
                .get(header::ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));

        self.telemetry.record_stream(
            video_id,
            &active.resolved_id,
            mode_label,
            &active.acodec,
            active.abr,
        );

        if *method == Method::HEAD {
            return Ok((status, headers, Body::empty()).into_response());
        }

        self.telemetry.active_streams.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveStreamGuard {
            telemetry: self.telemetry.clone(),
        };

        struct DirectResumeState {
            pipeline: Arc<StreamPipeline>,
            video_id: String,
            fg_epoch: u64,
            active: ResolvedAudio,
            failed_clients: Vec<String>,
            preferred_codec: String,
            format_pref: String,
            hint: TrackHint,
            cursor: u64,
            expected_end: Option<u64>,
            accepts_ranges: bool,
            resumes_left: u8,
            bs: std::pin::Pin<
                Box<dyn futures::Stream<Item = Result<Bytes, reqwest::Error>> + Send>,
            >,
            _guard: ActiveStreamGuard,
        }

        let st = DirectResumeState {
            pipeline: self.clone(),
            video_id: video_id.to_string(),
            fg_epoch,
            active,
            failed_clients,
            preferred_codec: preferred_codec.to_string(),
            format_pref: format_pref.to_string(),
            hint: hint.clone(),
            cursor: initial_cursor,
            expected_end,
            accepts_ranges,
            resumes_left: 5,
            bs: Box::pin(upstream.bytes_stream()),
            _guard: guard,
        };

        let wrapped = stream::unfold(Some(st), move |opt_st| async move {
            use futures::StreamExt;
            let mut st = opt_st?;
            loop {
                if st.pipeline.is_download_abandoned(st.fg_epoch, &st.video_id) {
                    return None;
                }
                match st.bs.next().await {
                    Some(Ok(chunk)) => {
                        if !chunk.is_empty() {
                            let n = chunk.len() as u64;
                            st.cursor += n;
                            st.pipeline
                                .telemetry
                                .bytes_streamed
                                .fetch_add(n, Ordering::Relaxed);
                            return Some((Ok::<Bytes, std::io::Error>(chunk), Some(st)));
                        }
                    }
                    Some(Err(e)) => {
                        let incomplete = st.expected_end.is_none_or(|end| st.cursor <= end);
                        if !st.accepts_ranges
                            || !incomplete
                            || st.resumes_left == 0
                            || st.pipeline.is_download_abandoned(st.fg_epoch, &st.video_id)
                        {
                            return Some((Err(std::io::Error::other(e.to_string())), None));
                        }
                        st.resumes_left -= 1;
                    }
                    None => {
                        let incomplete = st
                            .expected_end
                            .is_some_and(|end| st.cursor <= end);
                        if !st.accepts_ranges
                            || !incomplete
                            || st.resumes_left == 0
                            || st.pipeline.is_download_abandoned(st.fg_epoch, &st.video_id)
                        {
                            return None;
                        }
                        st.resumes_left -= 1;
                    }
                }

                // Transparently resume Range from `st.cursor` after mid-stream CDN drops/timeouts
                let resume_range = match st.expected_end {
                    Some(end) if st.cursor <= end => format!("bytes={}-{end}", st.cursor),
                    Some(_) => return None,
                    None => format!("bytes={}-", st.cursor),
                };
                tokio::time::sleep(Duration::from_millis(200)).await;
                if st.pipeline.is_download_abandoned(st.fg_epoch, &st.video_id) {
                    return None;
                }
                let mut next_res = st
                    .pipeline
                    .fetch_upstream_with_retry(&st.active, Some(&resume_range))
                    .await;
                if let Ok(ref resp) = next_res {
                    if resp.status().as_u16() == 403 {
                        if let Ok(refreshed) = st
                            .pipeline
                            .refresh_after_403(
                                &st.active,
                                &mut st.failed_clients,
                                &st.preferred_codec,
                                &st.format_pref,
                                &st.hint,
                            )
                            .await
                        {
                            st.active = refreshed;
                            next_res = st
                                .pipeline
                                .fetch_upstream_with_retry(&st.active, Some(&resume_range))
                                .await;
                        }
                    }
                }
                match next_res {
                    Ok(resp) if resp.status().is_success() => {
                        st.bs = Box::pin(resp.bytes_stream());
                    }
                    Ok(resp) => {
                        return Some((
                            Err(std::io::Error::other(format!(
                                "Upstream resume HTTP {}",
                                resp.status()
                            ))),
                            None,
                        ));
                    }
                    Err(err) => {
                        return Some((Err(std::io::Error::other(err.message)), None));
                    }
                }
            }
        });

        Ok((status, headers, Body::from_stream(wrapped)).into_response())
    }

    async fn fetch_upstream_with_retry(
        &self,
        resolved: &ResolvedAudio,
        range_header: Option<&str>,
    ) -> Result<reqwest::Response, StreamError> {
        wait_until_ms(resolved.available_at_ms).await;
        let mut last_err = String::from("Upstream fetch failed");
        for attempt in 0..3 {
            let mut req = self.http.get(&resolved.url);
            for (k, v) in &resolved.headers {
                req = req.header(k, v);
            }
            if let Some(range) = range_header {
                req = req.header(header::RANGE, range);
            }
            // Only bound the initial response-header wait, never the total body transfer duration
            match timeout(Duration::from_secs(15), req.send()).await {
                Ok(Ok(res)) => {
                    if (res.status().is_server_error() || res.status().as_u16() == 429)
                        && attempt < 2
                    {
                        last_err = format!("Upstream HTTP {}", res.status());
                        tokio::time::sleep(Duration::from_millis(200 * (attempt as u64 + 1))).await;
                        continue;
                    }
                    return Ok(res);
                }
                Ok(Err(e)) => last_err = format!("Upstream fetch failed: {e}"),
                Err(_) => last_err = "Upstream response headers timed out".to_string(),
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(200 * (attempt as u64 + 1))).await;
            }
        }
        Err(StreamError::internal(last_err))
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_chunked_fmp4_live(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        seek_seconds: u64,
        fg_epoch: u64,
        live_mode: LiveStreamMode,
        ffmpeg_path: Option<&Path>,
    ) -> Result<Response, StreamError> {
        const CHUNK_SIZE: u64 = 512 * 1024;
        const EARLY_CHUNK_SIZE: u64 = 128 * 1024;
        const HEAD_PROBE_BYTES: u64 = 128 * 1024;
        const SEEK_PROBE_BYTES: u64 = 256 * 1024;
        const MAX_CACHED_HEAD_BYTES: usize = 256 * 1024;

        let mut active = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        let mut total_size = active.total_size;
        if total_size == 0 {
            total_size = extract_clen_from_url(&active.url);
        }
        let mut init_cancel =
            CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);

        let init_cache_key = format!("{}:{}", active.resolved_id, active.format_id);
        let mut cached_index = self.mp4_init_cache.get(&init_cache_key);
        if total_size == 0 {
            if let Some(ref idx) = cached_index {
                if idx.total_size > 0 {
                    total_size = idx.total_size;
                }
            }
        }
        let mut fetched_head: Option<Bytes> = if seek_seconds == 0 {
            cached_index
                .as_ref()
                .filter(|idx| idx.is_fmp4 && !idx.head_bytes.is_empty())
                .map(|idx| idx.head_bytes.clone())
        } else {
            None
        };
        let head_cache_hit = fetched_head.is_some();

        // If this initial head probe is cancelled/aborted before completing, evict the half-used
        // googlevideo.com URL from resolved_cache so re-clicking gets a fresh URL/cpn instead of
        // hitting a stalled/throttled edge session on the next click.
        struct AbortedHeadGuard<'a> {
            resolved_cache: &'a TTLCache<ResolvedAudio>,
            cache_key: String,
            completed: bool,
        }
        impl Drop for AbortedHeadGuard<'_> {
            fn drop(&mut self) {
                if !self.completed {
                    self.resolved_cache.delete(&self.cache_key);
                }
            }
        }
        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        let res_cache_key = format!("{video_id}:{preferred_codec}:{mode_bucket}");
        let mut head_guard = AbortedHeadGuard {
            resolved_cache: &self.resolved_cache,
            cache_key: res_cache_key,
            completed: head_cache_hit,
        };

        // Fetch initial head probe only when uncached (re-clicking an unfinished track serves cached head_bytes in <1ms)
        if cached_index.is_none() || (seek_seconds == 0 && fetched_head.is_none()) {
            let head_end = if total_size > 0 {
                (HEAD_PROBE_BYTES - 1).min(total_size - 1)
            } else {
                HEAD_PROBE_BYTES - 1
            };
            let range = format!("bytes=0-{head_end}");
            let (head_bytes, head_total) = self
                .fetch_chunk_with_403_refresh(
                    &mut active,
                    &mut failed_clients,
                    preferred_codec,
                    format_pref,
                    hint,
                    &range,
                    Some(&mut init_cancel),
                )
                .await?;
            if total_size == 0 {
                if let Some(t) = head_total {
                    total_size = t;
                }
            }
            if head_bytes.is_empty() {
                return Ok((StatusCode::BAD_GATEWAY, "Upstream returned empty stream").into_response());
            }
            let mut parsed = parse_mp4_init_and_sidx(&head_bytes);
            parsed.total_size = total_size;
            if parsed.is_fmp4 && head_bytes.len() <= MAX_CACHED_HEAD_BYTES {
                parsed.head_bytes = head_bytes.clone();
            }
            if total_size > 0 || !parsed.init_bytes.is_empty() {
                self.mp4_init_cache.set(init_cache_key.clone(), parsed.clone());
            }
            head_guard.completed = true;
            cached_index = Some(parsed);
            fetched_head = Some(head_bytes);
        } else {
            head_guard.completed = true;
        }

        let mut mp4_index = cached_index.unwrap_or_else(|| Mp4InitIndex {
            init_bytes: Bytes::new(),
            head_bytes: Bytes::new(),
            total_size: 0,
            duration_secs: 0.0,
            is_fmp4: false,
            has_sidx: false,
            sidx_end_offset: 0,
            segments: Vec::new(),
        });

        if !mp4_index.is_fmp4 {
            return Ok(mode_hint_response("native-stream"));
        }

        // For ultra-long mixes where `sidx` spans past the initial head probe, fetch full `sidx` on seek
        if seek_seconds > 0
            && mp4_index.has_sidx
            && mp4_index.segments.is_empty()
            && mp4_index.sidx_end_offset > HEAD_PROBE_BYTES
            && mp4_index.sidx_end_offset <= 1024 * 1024
        {
            let full_end = if total_size > 0 {
                (mp4_index.sidx_end_offset - 1).min(total_size - 1)
            } else {
                mp4_index.sidx_end_offset - 1
            };
            let range = format!("bytes=0-{full_end}");
            if let Ok((full_head, full_total)) = self
                .fetch_chunk_with_403_refresh(
                    &mut active,
                    &mut failed_clients,
                    preferred_codec,
                    format_pref,
                    hint,
                    &range,
                    Some(&mut init_cancel),
                )
                .await
            {
                if total_size == 0 {
                    if let Some(t) = full_total {
                        total_size = t;
                    }
                }
                let mut parsed = parse_mp4_init_and_sidx(&full_head);
                parsed.total_size = total_size;
                if parsed.is_fmp4 && !mp4_index.head_bytes.is_empty() {
                    parsed.head_bytes = mp4_index.head_bytes.clone();
                } else if parsed.is_fmp4 && full_head.len() <= MAX_CACHED_HEAD_BYTES {
                    parsed.head_bytes = full_head;
                }
                self.mp4_init_cache.set(init_cache_key.clone(), parsed.clone());
                mp4_index = parsed;
            }
        }

        let mut seek_applied = false;
        let mut seek_start_secs = 0.0f64;
        let mut first_payload: Option<Bytes> = None;
        let mut next_offset: u64 = 0;

        if seek_seconds > 0 {
            if let Some((seg_offset, seg_secs)) = lookup_sidx_seek(&mp4_index.segments, seek_seconds)
            {
                let first_seg_end = if total_size > 0 {
                    (seg_offset + SEEK_PROBE_BYTES - 1).min(total_size - 1)
                } else {
                    seg_offset + SEEK_PROBE_BYTES - 1
                };
                if seg_offset <= first_seg_end && !mp4_index.init_bytes.is_empty() {
                    let (media_chunk, media_total) = self
                        .fetch_chunk_with_403_refresh(
                            &mut active,
                            &mut failed_clients,
                            preferred_codec,
                            format_pref,
                            hint,
                            &format!("bytes={seg_offset}-{first_seg_end}"),
                            Some(&mut init_cancel),
                        )
                        .await?;
                    if total_size == 0 {
                        if let Some(t) = media_total {
                            total_size = t;
                        }
                    }
                    if !media_chunk.is_empty() {
                        let mut combined = Vec::with_capacity(
                            mp4_index.init_bytes.len() + media_chunk.len(),
                        );
                        combined.extend_from_slice(&mp4_index.init_bytes);
                        combined.extend_from_slice(&media_chunk);
                        seek_applied = true;
                        seek_start_secs = seg_secs;
                        next_offset = seg_offset + media_chunk.len() as u64;
                        first_payload = Some(Bytes::from(combined));
                    }
                }
            }
        }

        let first_payload = match first_payload {
            Some(p) => p,
            None => {
                let mut head = match fetched_head {
                    Some(h) => h,
                    None => {
                        let head_end = if total_size > 0 {
                            (HEAD_PROBE_BYTES - 1).min(total_size - 1)
                        } else {
                            HEAD_PROBE_BYTES - 1
                        };
                        let (head_bytes, head_total) = self
                            .fetch_chunk_with_403_refresh(
                                &mut active,
                                &mut failed_clients,
                                preferred_codec,
                                format_pref,
                                hint,
                                &format!("bytes=0-{head_end}"),
                                Some(&mut init_cancel),
                            )
                            .await?;
                        if total_size == 0 {
                            if let Some(t) = head_total {
                                total_size = t;
                            }
                        }
                        head_bytes
                    }
                };
                // For very long tracks (>1h) whose large `sidx` consumes or exceeds the initial head probe,
                // extend the first chunk past `sidx` so WebKit MSE receives playable audio frames immediately.
                let head_len = head.len() as u64;
                if mp4_index.has_sidx
                    && mp4_index.sidx_end_offset + 64 * 1024 > head_len
                    && mp4_index.sidx_end_offset <= 1024 * 1024
                    && (total_size == 0 || head_len < total_size)
                {
                    let target_end = if total_size > 0 {
                        (mp4_index.sidx_end_offset + 128 * 1024 - 1).min(total_size - 1)
                    } else {
                        mp4_index.sidx_end_offset + 128 * 1024 - 1
                    };
                    if target_end >= head_len {
                        if let Ok((extra, extra_total)) = self
                            .fetch_chunk_with_403_refresh(
                                &mut active,
                                &mut failed_clients,
                                preferred_codec,
                                format_pref,
                                hint,
                                &format!("bytes={head_len}-{target_end}"),
                                Some(&mut init_cancel),
                            )
                            .await
                        {
                            if total_size == 0 {
                                if let Some(t) = extra_total {
                                    total_size = t;
                                }
                            }
                            if !extra.is_empty() {
                                let mut combined = Vec::with_capacity(head.len() + extra.len());
                                combined.extend_from_slice(&head);
                                combined.extend_from_slice(&extra);
                                head = Bytes::from(combined);
                            }
                        }
                    }
                }
                if head.len() <= MAX_CACHED_HEAD_BYTES && head.len() > mp4_index.head_bytes.len() {
                    mp4_index.head_bytes = head.clone();
                    mp4_index.total_size = total_size;
                    self.mp4_init_cache.set(init_cache_key, mp4_index.clone());
                }
                next_offset = head.len() as u64;
                head
            }
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: Vec::new(),
        };

        enum FeedSink {
            Direct(tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>),
            Pipe {
                stdin: tokio::process::ChildStdin,
                err_tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
            },
        }
        impl FeedSink {
            async fn write_chunk(
                &mut self,
                bytes: Bytes,
                cancel: &mut CancelSignal,
            ) -> bool {
                match self {
                    Self::Direct(tx) => tokio::select! {
                        biased;
                        _ = cancel.cancelled() => false,
                        res = tx.send(Ok(bytes)) => res.is_ok(),
                    },
                    Self::Pipe { stdin, .. } => tokio::select! {
                        biased;
                        _ = cancel.cancelled() => false,
                        res = stdin.write_all(&bytes) => res.is_ok(),
                    },
                }
            }
            async fn send_err(&self, err: std::io::Error) {
                match self {
                    Self::Direct(tx) => {
                        let _ = tx.send(Err(err)).await;
                    }
                    Self::Pipe { err_tx, .. } => {
                        let _ = err_tx.send(Err(err)).await;
                    }
                }
            }
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(
            if matches!(live_mode, LiveStreamMode::Pcm { .. }) {
                12
            } else {
                4
            },
        );

        let mut sink = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => {
                let ff = ffmpeg_path.ok_or_else(|| StreamError::internal("ffmpeg unavailable"))?;
                let sr_str = sample_rate.to_string();
                let (child, stdin_opt, stdout) = spawn_ffmpeg_pipe(
                    ff,
                    &["-f", "mp4", "-i", "pipe:0"],
                    &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                    true,
                )
                .map_err(StreamError::internal)?;
                let stdin = stdin_opt.ok_or_else(|| StreamError::internal("ffmpeg stdin missing"))?;
                let out_cancel = CancelSignal::combined(
                    Some(cancelled.clone()),
                    Some(cancel_rx.clone()),
                    Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                spawn_ffmpeg_stdout_reader(
                    child,
                    stdout,
                    tx.clone(),
                    out_cancel,
                    cancelled.clone(),
                );
                FeedSink::Pipe {
                    stdin,
                    err_tx: tx,
                }
            }
            _ => FeedSink::Direct(tx),
        };

        let active_acodec = active.acodec.clone();
        let active_abr = active.abr;
        let active_resolved_id = active.resolved_id.clone();
        let active_duration = active.duration;

        let pipeline = self.clone();
        let pref_codec = preferred_codec.to_string();
        let fmt_pref = format_pref.to_string();
        let hint_clone = hint.clone();
        let cancelled_bg = cancelled.clone();
        let fg_epoch_rx = self.foreground_epoch_tx.subscribe();

        tokio::spawn(async move {
            let mut bg_cancel = CancelSignal::combined(
                Some(cancelled_bg.clone()),
                Some(cancel_rx),
                Some((fg_epoch_rx, fg_epoch)),
            );
            if bg_cancel.is_cancelled() || !sink.write_chunk(first_payload, &mut bg_cancel).await {
                return;
            }
            let mut chunks_sent: u32 = 0;
            loop {
                if bg_cancel.is_cancelled() {
                    break;
                }
                if total_size > 0 && next_offset >= total_size {
                    break;
                }
                let step = if chunks_sent < 2 {
                    EARLY_CHUNK_SIZE
                } else {
                    CHUNK_SIZE
                };
                let end = if total_size > 0 {
                    (next_offset + step - 1).min(total_size - 1)
                } else {
                    next_offset + step - 1
                };
                let range = format!("bytes={next_offset}-{end}");
                match pipeline
                    .fetch_chunk_with_403_refresh_outcome(
                        &mut active,
                        &mut failed_clients,
                        &pref_codec,
                        &fmt_pref,
                        &hint_clone,
                        &range,
                        Some(&mut bg_cancel),
                    )
                    .await
                {
                    Ok(ChunkFetchOutcome::Bytes { data: bytes, .. }) => {
                        if bg_cancel.is_cancelled() || bytes.is_empty() {
                            break;
                        }
                        let len = bytes.len() as u64;
                        next_offset += len;
                        chunks_sent = chunks_sent.saturating_add(1);
                        if !sink.write_chunk(bytes, &mut bg_cancel).await {
                            break;
                        }
                        if total_size == 0 && len < step {
                            break;
                        }
                    }
                    Ok(ChunkFetchOutcome::Eof) => break,
                    Ok(ChunkFetchOutcome::Forbidden) => {
                        sink.send_err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Upstream HTTP 403",
                        ))
                        .await;
                        break;
                    }
                    Err(e) => {
                        if !bg_cancel.is_cancelled() {
                            sink.send_err(std::io::Error::other(e)).await;
                        }
                        break;
                    }
                }
            }
        });

        let first_chunk = if matches!(live_mode, LiveStreamMode::Pcm { .. }) {
            match recv_first_live_chunk(&mut rx, &mut init_cancel, "PCM stream").await {
                Ok(chunk) => Some(chunk),
                Err(e) => {
                    drop(cancel_guard);
                    return Err(StreamError::internal(e));
                }
            }
        } else {
            None
        };

        let mut headers = HeaderMap::new();
        let dur_secs = if mp4_index.duration_secs > 0.0 {
            mp4_index.duration_secs
        } else {
            active_duration as f64
        };
        let pipeline_label = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => {
                set_pcm_response_headers(&mut headers, sample_rate, "pcm-stream-fmp4", dur_secs);
                "pcm-stream-fmp4"
            }
            _ => {
                let codec_mime = mse_codec_mime(&active_acodec);
                set_header(&mut headers, header::CONTENT_TYPE, "audio/mp4");
                set_header(&mut headers, header::CACHE_CONTROL, "no-store");
                set_custom_header(&mut headers, "x-mymuse-mode", "mse-fmp4");
                set_custom_header(&mut headers, "x-mymuse-codec-mime", &codec_mime);
                set_custom_header(&mut headers, "x-mymuse-pipeline", "mse-stream-fmp4");
                "mse-stream-fmp4"
            }
        };
        if mp4_index.has_sidx {
            set_custom_header(&mut headers, "x-mymuse-seekable", "1");
        }
        set_custom_header(
            &mut headers,
            "x-mymuse-seek-applied",
            if seek_applied { "1" } else { "0" },
        );
        if seek_applied {
            set_custom_header(&mut headers, "x-mymuse-seek-start", &format!("{seek_start_secs:.3}"));
        }
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("{} {}kbps", active_acodec, active_abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &active_resolved_id);

        self.telemetry.record_stream(
            video_id,
            &active_resolved_id,
            pipeline_label,
            &active_acodec,
            active_abr,
        );

        Ok(self.build_live_stream_response(headers, first_chunk, rx, cancel_guard))
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_chunk_with_403_refresh(
        self: &Arc<Self>,
        active: &mut ResolvedAudio,
        failed_clients: &mut Vec<String>,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        range: &str,
        cancel: Option<&mut CancelSignal>,
    ) -> Result<(Bytes, Option<u64>), StreamError> {
        match self
            .fetch_chunk_with_403_refresh_outcome(
                active,
                failed_clients,
                preferred_codec,
                format_pref,
                hint,
                range,
                cancel,
            )
            .await
        {
            Ok(ChunkFetchOutcome::Bytes { data, total_size }) => Ok((data, total_size)),
            Ok(ChunkFetchOutcome::Eof) => Ok((Bytes::new(), None)),
            Ok(ChunkFetchOutcome::Forbidden) => Err(StreamError::internal("Upstream HTTP 403")),
            Err(e) => Err(StreamError::internal(e)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_chunk_with_403_refresh_outcome(
        self: &Arc<Self>,
        active: &mut ResolvedAudio,
        failed_clients: &mut Vec<String>,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        range: &str,
        mut cancel: Option<&mut CancelSignal>,
    ) -> Result<ChunkFetchOutcome, String> {
        for attempt in 0..3 {
            wait_until_ms_cancellable(active.available_at_ms, cancel.as_deref_mut()).await?;
            match fetch_range_chunk_with_retry(
                &self.http,
                &active.url,
                &active.headers,
                Some(range),
                cancel.as_deref_mut(),
            )
            .await?
            {
                ChunkFetchOutcome::Forbidden if attempt < 2 => {
                    if cancel.as_deref().is_some_and(CancelSignal::is_cancelled) {
                        return Err("Download superseded".to_string());
                    }
                    let is_initial_chunk = range.starts_with("bytes=0-");
                    let refresh_fut = self.refresh_after_403_opts(
                        active,
                        failed_clients,
                        preferred_codec,
                        format_pref,
                        hint,
                        is_initial_chunk,
                    );
                    let refreshed = if let Some(sig) = cancel.as_deref_mut() {
                        tokio::select! {
                            biased;
                            _ = sig.cancelled() => return Err("Download superseded".to_string()),
                            res = refresh_fut => res.map_err(|e| e.message)?,
                        }
                    } else {
                        refresh_fut.await.map_err(|e| e.message)?
                    };
                    *active = refreshed;
                }
                other => return Ok(other),
            }
        }
        Ok(ChunkFetchOutcome::Forbidden)
    }

    async fn download_fast_hls_to_cache(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        cancel: Option<CancelSignal>,
        is_bg_prefetch: bool,
    ) -> Result<PathBuf, String> {
        let Some(hls) = resolved.hls.clone() else {
            return Err("No HLS stream available".to_string());
        };
        let Some(ffmpeg_path) = self.sidecars.binaries.read().await.ffmpeg_path.clone() else {
            return Err("ffmpeg unavailable".to_string());
        };

        let final_path = self.audio_disk_cache.file_path(&hls.cache_filename);
        if final_path.exists() && !is_fragmented_mp4(&final_path) {
            return Ok(final_path);
        }

        for _ in 0..2 {
            if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err(if is_bg_prefetch {
                    "Prefetch superseded".to_string()
                } else {
                    "Download superseded".to_string()
                });
            }
            let mut rx_opt = None;
            {
                let mut guard = self
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get(&final_path) {
                    if let ActiveDownloadEntry::Batch(tx) = entry {
                        rx_opt = Some(tx.subscribe());
                    }
                }
                if rx_opt.is_none() {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(final_path.clone(), ActiveDownloadEntry::Batch(tx));
                }
            }
            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(Ok(path)) => return Ok(path),
                    Ok(Err(e))
                        if !is_bg_prefetch
                            && (e == "Prefetch superseded" || e == "Download superseded") =>
                    {
                        continue
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_) if !is_bg_prefetch => continue,
                    Err(_) => return Err("HLS waiter dropped".to_string()),
                }
            }

            let batch_guard = ActiveBatchGuard {
                map: &self.active_downloads,
                key: final_path.clone(),
                done: false,
            };
            let res = self
                .run_fast_hls_download(&hls, &final_path, &ffmpeg_path, cancel.clone(), is_bg_prefetch)
                .await;
            batch_guard.complete(&res);
            self.process_prefetch_queue();
            return res;
        }
        Err("HLS download retry exhausted".to_string())
    }

    fn build_live_stream_response(
        &self,
        headers: HeaderMap,
        first_chunk: Option<Bytes>,
        rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
        cancel_guard: LiveCancelGuard,
    ) -> Response {
        self.telemetry.active_streams.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveStreamGuard {
            telemetry: self.telemetry.clone(),
        };
        if let Some(ref c) = first_chunk {
            self.telemetry
                .bytes_streamed
                .fetch_add(c.len() as u64, Ordering::Relaxed);
        }

        struct LiveStreamState {
            rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
            telemetry: Arc<TelemetryState>,
            _cancel_guard: LiveCancelGuard,
            _guard: ActiveStreamGuard,
        }

        let state = LiveStreamState {
            rx,
            telemetry: self.telemetry.clone(),
            _cancel_guard: cancel_guard,
            _guard: guard,
        };
        let rest_stream = stream::unfold(state, |mut st| async move {
            match st.rx.recv().await {
                Some(Ok(bytes)) => {
                    st.telemetry
                        .bytes_streamed
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    Some((Ok(bytes), st))
                }
                Some(Err(e)) => Some((Err(e), st)),
                None => None,
            }
        });

        use futures::StreamExt;
        match first_chunk {
            Some(first) => {
                let combined =
                    futures::stream::once(async move { Ok::<Bytes, std::io::Error>(first) })
                        .chain(rest_stream);
                (StatusCode::OK, headers, Body::from_stream(combined)).into_response()
            }
            None => (StatusCode::OK, headers, Body::from_stream(rest_stream)).into_response(),
        }
    }

    async fn stream_cached_file_pcm(
        self: &Arc<Self>,
        ffmpeg_path: &Path,
        hit: &CachedFileMeta,
        video_id: &str,
        seek_seconds: u64,
        sample_rate: u32,
        fg_epoch: u64,
    ) -> Result<Response, String> {
        let path_str = hit.file_path.to_string_lossy().to_string();
        let seek_str = seek_seconds.to_string();
        let sr_str = sample_rate.to_string();
        let mut input_args: Vec<&str> = Vec::with_capacity(4);
        if seek_seconds > 0 {
            input_args.push("-ss");
            input_args.push(&seek_str);
        }
        input_args.push("-i");
        input_args.push(&path_str);

        let (child, _stdin_opt, stdout) = spawn_ffmpeg_pipe(
            ffmpeg_path,
            &input_args,
            &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
            false,
        )?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(12);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: Vec::new(),
        };

        let out_cancel = CancelSignal::combined(
            Some(cancelled.clone()),
            Some(cancel_rx),
            Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
        );
        spawn_ffmpeg_stdout_reader(child, stdout, tx, out_cancel, cancelled);

        let mut init_cancel =
            CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);
        let first_chunk = match recv_first_live_chunk(&mut rx, &mut init_cancel, "Cached PCM").await {
            Ok(c) => c,
            Err(e) => {
                drop(cancel_guard);
                return Err(e);
            }
        };

        let mut headers = HeaderMap::new();
        set_pcm_response_headers(&mut headers, sample_rate, "pcm-cache-webm", 0.0);
        set_custom_header(&mut headers, "x-mymuse-seekable", "1");
        set_custom_header(
            &mut headers,
            "x-mymuse-seek-applied",
            if seek_seconds > 0 { "1" } else { "0" },
        );
        if seek_seconds > 0 {
            set_custom_header(&mut headers, "x-mymuse-seek-start", &format!("{seek_seconds}.000"));
        }
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("{} {}kbps", hit.acodec, hit.abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &hit.resolved_id);

        self.telemetry
            .cache_hits
            .fetch_add(1, Ordering::Relaxed);
        self.telemetry.record_stream(
            video_id,
            &hit.resolved_id,
            "pcm-cache-webm",
            &hit.acodec,
            hit.abr,
        );

        Ok(self.build_live_stream_response(headers, Some(first_chunk), rx, cancel_guard))
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_upstream_audio_pcm(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        ffmpeg_path: &Path,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        seek_seconds: u64,
        sample_rate: u32,
        fg_epoch: u64,
    ) -> Result<Response, String> {
        let mut active = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        let mut upstream = self
            .fetch_upstream_with_retry(&active, Some("bytes=0-"))
            .await
            .map_err(|e| e.message)?;

        for _ in 0..2 {
            if upstream.status().as_u16() != 403 {
                break;
            }
            active = self
                .refresh_after_403(&active, &mut failed_clients, preferred_codec, format_pref, hint)
                .await
                .map_err(|e| e.message)?;
            upstream = self
                .fetch_upstream_with_retry(&active, Some("bytes=0-"))
                .await
                .map_err(|e| e.message)?;
        }
        if !upstream.status().is_success() {
            return Err(format!(
                "Upstream {} HTTP {}",
                active.ext.to_ascii_uppercase(),
                upstream.status()
            ));
        }

        let in_fmt = ffmpeg_input_format_for_ext(&active.ext);
        let final_url = upstream.url().to_string();
        let accepts_ranges = upstream
            .headers()
            .get(header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        let sr_str = sample_rate.to_string();
        let seek_str = seek_seconds.to_string();

        // For large files (>8MB e.g. Archive FLAC / Audius WAV), let FFmpeg HTTP Range-seek directly
        let use_http_seek = seek_seconds > 0
            && accepts_ranges
            && active.ext != "webm"
            && active.headers.is_empty()
            && !final_url.is_empty()
            && active.total_size > 8 * 1024 * 1024;

        let mut upstream_opt = Some(upstream);
        let (child, stdin_opt, stdout) = if use_http_seek {
            upstream_opt.take();
            spawn_ffmpeg_pipe(
                ffmpeg_path,
                &[
                    "-ss",
                    &seek_str,
                    "-reconnect",
                    "1",
                    "-reconnect_streamed",
                    "1",
                    "-f",
                    in_fmt,
                    "-i",
                    &final_url,
                ],
                &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                false,
            )?
        } else {
            let mut out_args: Vec<&str> = Vec::with_capacity(9);
            if seek_seconds > 0 {
                out_args.push("-ss");
                out_args.push(&seek_str);
            }
            out_args.extend_from_slice(&["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"]);
            spawn_ffmpeg_pipe(
                ffmpeg_path,
                &["-f", in_fmt, "-i", "pipe:0"],
                &out_args,
                true,
            )?
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(12);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: Vec::new(),
        };

        let out_cancel = CancelSignal::combined(
            Some(cancelled.clone()),
            Some(cancel_rx.clone()),
            Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
        );
        spawn_ffmpeg_stdout_reader(child, stdout, tx.clone(), out_cancel, cancelled.clone());

        if let (Some(mut stdin), Some(upstream)) = (stdin_opt, upstream_opt.take()) {
            let mut feed_cancel = CancelSignal::combined(
                Some(cancelled),
                Some(cancel_rx),
                Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
            );
            tokio::spawn(async move {
                use futures::StreamExt;
                let mut bs = upstream.bytes_stream();
                while !feed_cancel.is_cancelled() {
                    let next_item = tokio::select! {
                        biased;
                        _ = feed_cancel.cancelled() => break,
                        item = bs.next() => item,
                    };
                    match next_item {
                        Some(Ok(chunk)) if !chunk.is_empty() => {
                            let write_ok = tokio::select! {
                                biased;
                                _ = feed_cancel.cancelled() => false,
                                res = stdin.write_all(&chunk) => res.is_ok(),
                            };
                            if !write_ok {
                                break;
                            }
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(e)) => {
                            if !feed_cancel.is_cancelled() {
                                let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                            }
                            break;
                        }
                        None => break,
                    }
                }
            });
        }

        let mut init_cancel =
            CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);
        let first_chunk = match recv_first_live_chunk(&mut rx, &mut init_cancel, "Audio PCM").await {
            Ok(c) => c,
            Err(e) => {
                drop(cancel_guard);
                return Err(e);
            }
        };

        let pipeline_label = format!("pcm-stream-{}", sanitize_token(&active.ext, "audio"));
        let mut headers = HeaderMap::new();
        set_pcm_response_headers(
            &mut headers,
            sample_rate,
            &pipeline_label,
            active.duration as f64,
        );
        set_custom_header(&mut headers, "x-mymuse-seekable", "1");
        set_custom_header(
            &mut headers,
            "x-mymuse-seek-applied",
            if seek_seconds > 0 { "1" } else { "0" },
        );
        if seek_seconds > 0 {
            set_custom_header(
                &mut headers,
                "x-mymuse-seek-start",
                &format!("{seek_seconds}.000"),
            );
        }
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("{} {}kbps", active.acodec, active.abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &active.resolved_id);
        if !active.client_used.is_empty() {
            set_custom_header(&mut headers, "x-mymuse-source", &active.client_used);
        }

        self.telemetry.record_stream(
            video_id,
            &active.resolved_id,
            &pipeline_label,
            &active.acodec,
            active.abr,
        );

        Ok(self.build_live_stream_response(headers, Some(first_chunk), rx, cancel_guard))
    }

    async fn stream_hls_live(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        ffmpeg_path: &Path,
        video_id: &str,
        fg_epoch: u64,
        live_mode: LiveStreamMode,
    ) -> Result<Response, String> {
        let hls = resolved
            .hls
            .as_ref()
            .ok_or_else(|| "No HLS stream".to_string())?
            .clone();
        let mut init_cancel =
            CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);
        wait_until_ms_cancellable(hls.available_at_ms, Some(&mut init_cancel)).await?;

        let (seg_urls, is_fmp4) =
            fetch_hls_segments_list(&self.http, &hls, Some(&mut init_cancel), "Download superseded")
                .await?;
        if seg_urls.is_empty() {
            return Err("HLS playlist empty".to_string());
        }

        let in_fmt = if is_fmp4 { "mp4" } else { "aac" };
        let sr_str;
        let (child, stdin_opt, stdout) = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => {
                sr_str = sample_rate.to_string();
                spawn_ffmpeg_pipe(
                    ffmpeg_path,
                    &["-f", in_fmt, "-i", "pipe:0"],
                    &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                    true,
                )?
            }
            _ => spawn_ffmpeg_pipe(
                ffmpeg_path,
                &["-f", in_fmt, "-i", "pipe:0"],
                &[
                    "-c:a",
                    "copy",
                    "-f",
                    "mp4",
                    "-movflags",
                    "frag_keyframe+empty_moov+default_base_moof",
                    "-frag_duration",
                    "1500000",
                    "pipe:1",
                ],
                true,
            )?,
        };
        let mut stdin = stdin_opt.ok_or_else(|| "ffmpeg stdin missing".to_string())?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let notify = Arc::new(tokio::sync::Notify::new());
        let feed_progress_notify = Arc::new(tokio::sync::Notify::new());

        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: vec![notify.clone(), feed_progress_notify.clone()],
        };

        let out_cancel = CancelSignal::combined(
            Some(cancelled.clone()),
            Some(cancel_rx.clone()),
            Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
        );
        spawn_ffmpeg_stdout_reader(child, stdout, tx.clone(), out_cancel, cancelled.clone());

        let pipeline = self.clone();
        let hls_headers = hls.headers.clone();
        let cancelled_feed = cancelled;
        let notify_feed = notify;
        let feed_prog_feed = feed_progress_notify;
        let feed_cancel_rx = cancel_rx;

        tokio::spawn(async move {
            const MAX_LOOKAHEAD_SEGS: usize = 16;
            let total_segs = seg_urls.len();
            let seg_urls = Arc::new(seg_urls);
            let ready_map: Arc<Mutex<HashMap<usize, Bytes>>> = Arc::new(Mutex::new(HashMap::new()));
            let next_fetch = Arc::new(AtomicUsize::new(0));
            let next_feed_atomic = Arc::new(AtomicUsize::new(0));
            let fetch_err: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
            let workers_n = total_segs.min(5);

            let mut workers = Vec::with_capacity(workers_n);
            for _ in 0..workers_n {
                let http = pipeline.http.clone();
                let hdrs = hls_headers.clone();
                let urls = seg_urls.clone();
                let rm = ready_map.clone();
                let nf = next_fetch.clone();
                let nfeed = next_feed_atomic.clone();
                let ntf = notify_feed.clone();
                let fp = feed_prog_feed.clone();
                let fe = fetch_err.clone();
                let canc = cancelled_feed.clone();
                let mut worker_cancel = CancelSignal::combined(
                    Some(canc),
                    Some(feed_cancel_rx.clone()),
                    Some((pipeline.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                workers.push(tokio::spawn(async move {
                    loop {
                        if worker_cancel.is_cancelled()
                            || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                        {
                            break;
                        }
                        let idx = nf.fetch_add(1, Ordering::Relaxed);
                        if idx >= urls.len() {
                            break;
                        }
                        while idx > nfeed.load(Ordering::Acquire).saturating_add(MAX_LOOKAHEAD_SEGS) {
                            if worker_cancel.is_cancelled()
                                || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                            {
                                return;
                            }
                            tokio::select! {
                                biased;
                                _ = worker_cancel.cancelled() => return,
                                _ = fp.notified() => {}
                            }
                        }
                        match fetch_segment_with_retry(
                            &http,
                            &urls[idx],
                            &hdrs,
                            Some(&mut worker_cancel),
                        )
                        .await
                        {
                            Ok(bytes) => {
                                rm.lock().await.insert(idx, bytes);
                                ntf.notify_one();
                            }
                            Err(e) => {
                                if !worker_cancel.is_cancelled() {
                                    let mut g = fe.lock().unwrap_or_else(|err| err.into_inner());
                                    if g.is_none() {
                                        *g = Some(e);
                                    }
                                }
                                ntf.notify_one();
                                break;
                            }
                        }
                    }
                }));
            }

            let mut feed_cancel = CancelSignal::combined(
                Some(cancelled_feed),
                Some(feed_cancel_rx),
                Some((pipeline.foreground_epoch_tx.subscribe(), fg_epoch)),
            );
            let mut next_feed = 0usize;
            while next_feed < total_segs {
                if feed_cancel.is_cancelled() {
                    break;
                }
                let maybe_seg = ready_map.lock().await.remove(&next_feed);
                if let Some(seg) = maybe_seg {
                    let write_ok = tokio::select! {
                        biased;
                        _ = feed_cancel.cancelled() => false,
                        res = stdin.write_all(&seg) => res.is_ok(),
                    };
                    if !write_ok {
                        break;
                    }
                    next_feed += 1;
                    next_feed_atomic.store(next_feed, Ordering::Release);
                    feed_prog_feed.notify_waiters();
                    continue;
                }
                let err_opt = {
                    let guard = fetch_err.lock().unwrap_or_else(|e| e.into_inner());
                    guard.clone()
                };
                if let Some(err) = err_opt {
                    let _ = tx.send(Err(std::io::Error::other(err))).await;
                    break;
                }
                tokio::select! {
                    biased;
                    _ = feed_cancel.cancelled() => break,
                    _ = notify_feed.notified() => {}
                }
            }

            feed_prog_feed.notify_waiters();
            drop(stdin);
            for w in workers {
                let _ = w.await;
            }
        });

        let first_chunk = match recv_first_live_chunk(&mut rx, &mut init_cancel, "Live HLS").await {
            Ok(c) => c,
            Err(e) => {
                drop(cancel_guard);
                return Err(e);
            }
        };

        let mut headers = HeaderMap::new();
        let pipeline_label = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => {
                set_pcm_response_headers(
                    &mut headers,
                    sample_rate,
                    "pcm-hls-live",
                    resolved.duration as f64,
                );
                "pcm-hls-live"
            }
            _ => {
                set_header(&mut headers, header::CONTENT_TYPE, "audio/mp4");
                set_header(&mut headers, header::CACHE_CONTROL, "no-store");
                set_custom_header(&mut headers, "x-mymuse-mode", "mse-fmp4");
                set_custom_header(
                    &mut headers,
                    "x-mymuse-codec-mime",
                    "audio/mp4; codecs=\"mp4a.40.2\"",
                );
                set_custom_header(&mut headers, "x-mymuse-pipeline", "mse-hls-live");
                "mse-hls-live"
            }
        };
        set_custom_header(
            &mut headers,
            "x-mymuse-codec",
            &format!("aac {}kbps", hls.abr),
        );
        set_custom_header(&mut headers, "x-mymuse-resolved-id", &resolved.resolved_id);
        if !resolved.client_used.is_empty() {
            set_custom_header(&mut headers, "x-mymuse-source", &resolved.client_used);
        }

        self.telemetry
            .record_stream(video_id, &resolved.resolved_id, pipeline_label, "aac", hls.abr);

        Ok(self.build_live_stream_response(headers, Some(first_chunk), rx, cancel_guard))
    }

    async fn run_fast_hls_download(
        &self,
        hls: &HlsInfo,
        final_path: &Path,
        ffmpeg_path: &Path,
        mut cancel: Option<CancelSignal>,
        is_bg_prefetch: bool,
    ) -> Result<PathBuf, String> {
        let cancel_err = if is_bg_prefetch {
            "Prefetch superseded"
        } else {
            "Download superseded"
        };
        wait_until_ms_cancellable(hls.available_at_ms, cancel.as_mut())
            .await
            .map_err(|_| cancel_err.to_string())?;
        if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Err(cancel_err.to_string());
        }

        let (seg_urls, is_fmp4) =
            fetch_hls_segments_list(&self.http, hls, cancel.as_mut(), cancel_err).await?;
        if seg_urls.is_empty() {
            return Err("HLS playlist empty".to_string());
        }

        let total_segs = seg_urls.len();
        let seg_urls = Arc::new(seg_urls);
        let buffers: Arc<Vec<StdMutex<Option<Bytes>>>> =
            Arc::new((0..total_segs).map(|_| StdMutex::new(None)).collect());
        let cursor = Arc::new(AtomicUsize::new(0));
        // Keep background prefetch gentle (2 workers) so it never starves foreground streaming.
        let max_workers = if is_bg_prefetch { 2 } else { 6 };
        let concurrency = total_segs.min(max_workers);

        let mut workers = Vec::with_capacity(concurrency);
        for _ in 0..concurrency {
            let http = self.http.clone();
            let headers = hls.headers.clone();
            let urls = seg_urls.clone();
            let bufs = buffers.clone();
            let cur = cursor.clone();
            let mut worker_cancel = cancel.clone();
            let worker_cancel_err = cancel_err;
            workers.push(tokio::spawn(async move {
                loop {
                    if worker_cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                        return Err(worker_cancel_err.to_string());
                    }
                    let idx = cur.fetch_add(1, Ordering::Relaxed);
                    if idx >= urls.len() {
                        break;
                    }
                    let data = fetch_segment_with_retry(
                        &http,
                        &urls[idx],
                        &headers,
                        worker_cancel.as_mut(),
                    )
                    .await
                    .map_err(|e| {
                        if worker_cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                            worker_cancel_err.to_string()
                        } else {
                            e
                        }
                    })?;
                    *bufs[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(data);
                }
                Ok::<(), String>(())
            }));
        }

        for w in workers {
            w.await.map_err(|e| format!("HLS worker join: {e}"))??;
        }
        if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Err(cancel_err.to_string());
        }

        let stamp = now_ms();
        let raw_ext = if is_fmp4 { "raw.m4a" } else { "raw.aac" };
        let raw_tmp = PathBuf::from(format!("{}.{stamp}.{raw_ext}", final_path.display()));
        let part_m4a = PathBuf::from(format!("{}.{stamp}.part.m4a", final_path.display()));

        let write_res: Result<(), String> = async {
            let mut total_len = 0usize;
            let mut chunks = Vec::with_capacity(total_segs);
            for slot in buffers.iter() {
                if let Some(chunk) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    total_len += chunk.len();
                    chunks.push(chunk);
                }
            }
            let mut joined = Vec::with_capacity(total_len);
            for chunk in chunks {
                joined.extend_from_slice(&chunk);
            }
            tokio::fs::write(&raw_tmp, &joined)
                .await
                .map_err(|e| format!("raw.aac write: {e}"))?;
            drop(joined);

            remux_to_faststart_m4a(ffmpeg_path, &raw_tmp, &part_m4a).await?;
            tokio::fs::rename(&part_m4a, final_path)
                .await
                .map_err(|e| format!("HLS rename failed: {e}"))?;
            Ok(())
        }
        .await;

        let _ = tokio::fs::remove_file(&raw_tmp).await;
        let _ = tokio::fs::remove_file(&part_m4a).await;
        write_res?;

        self.verified_cache_meta
            .delete(&final_path.to_string_lossy());
        self.telemetry
            .fast_hls_count
            .fetch_add(1, Ordering::Relaxed);
        let cache = self.audio_disk_cache.clone();
        tokio::spawn(async move { cache.prune_if_needed().await });
        Ok(final_path.to_path_buf())
    }

    async fn download_and_remux_m4a(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        cancel: Option<CancelSignal>,
    ) -> Result<PathBuf, String> {
        let Some(ffmpeg_path) = self.sidecars.binaries.read().await.ffmpeg_path.clone() else {
            return Err("ffmpeg unavailable".to_string());
        };

        let final_path = self.audio_disk_cache.file_path(&resolved.cache_filename);
        if final_path.exists() && !is_fragmented_mp4(&final_path) {
            return Ok(final_path);
        }
        if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Err("Download superseded".to_string());
        }

        let mut rx_opt = None;
        let mut existing_prog: Option<(Arc<ProgressiveState>, ProgressiveConsumerGuard)> = None;
        {
            let mut guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match guard.get(&final_path) {
                Some(ActiveDownloadEntry::Batch(tx)) => {
                    rx_opt = Some(tx.subscribe());
                }
                Some(ActiveDownloadEntry::Progressive(st))
                    if st.needs_remux
                        && !st.cleaned_up.load(Ordering::Acquire)
                        && !st.abort_flag.load(Ordering::Acquire)
                        && !self.is_progressive_abandoned(st)
                        && st.error.lock().unwrap_or_else(|e| e.into_inner()).is_none() =>
                {
                    st.active_waiters.fetch_add(1, Ordering::AcqRel);
                    let cg = ProgressiveConsumerGuard { state: st.clone() };
                    existing_prog = Some((st.clone(), cg));
                }
                _ => {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(final_path.clone(), ActiveDownloadEntry::Batch(tx));
                }
            }
        }
        if let Some((st, _cg)) = existing_prog {
            let mut rx = st.progress_tx.subscribe();
            loop {
                let (_, done, err) = rx.borrow_and_update().clone();
                if let Some(msg) = err {
                    return Err(msg);
                }
                if done && st.remux_done.load(Ordering::Acquire) {
                    if final_path.exists() {
                        return Ok(final_path);
                    }
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
            if final_path.exists() && !is_fragmented_mp4(&final_path) {
                return Ok(final_path);
            }
            return Err("Progressive remux did not produce faststart M4A".to_string());
        }
        if let Some(mut rx) = rx_opt {
            return rx.recv().await.map_err(|_| "M4A waiter dropped".to_string())?;
        }

        let batch_guard = ActiveBatchGuard {
            map: &self.active_downloads,
            key: final_path.clone(),
            done: false,
        };

        let stamp = now_ms();
        let raw_part = PathBuf::from(format!("{}.{stamp}.frag.m4a", final_path.display()));
        let fast_part = PathBuf::from(format!("{}.{stamp}.fast.m4a", final_path.display()));

        let res: Result<PathBuf, String> = async {
            let raw_bytes = self
                .download_parallel_to_bytes(
                    resolved,
                    preferred_codec,
                    format_pref,
                    hint,
                    cancel.clone(),
                )
                .await?;
            if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err("Download superseded".to_string());
            }
            tokio::fs::write(&raw_part, &raw_bytes)
                .await
                .map_err(|e| format!("M4A temp write: {e}"))?;
            drop(raw_bytes);
            remux_to_faststart_m4a(&ffmpeg_path, &raw_part, &fast_part).await?;
            tokio::fs::rename(&fast_part, &final_path)
                .await
                .map_err(|e| format!("M4A rename: {e}"))?;
            self.verified_cache_meta
                .delete(&final_path.to_string_lossy());
            let cache = self.audio_disk_cache.clone();
            tokio::spawn(async move { cache.prune_if_needed().await });
            Ok(final_path.clone())
        }
        .await;

        let _ = tokio::fs::remove_file(&raw_part).await;
        let _ = tokio::fs::remove_file(&fast_part).await;

        batch_guard.complete(&res);
        self.process_prefetch_queue();
        res
    }

    async fn download_parallel_to_bytes(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        mut cancel: Option<CancelSignal>,
    ) -> Result<Vec<u8>, String> {
        const CONCURRENCY: usize = 6;

        let mut current = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        for attempt in 1..=3 {
            wait_until_ms_cancellable(current.available_at_ms, cancel.as_mut()).await?;
            if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err("Download superseded".to_string());
            }
            let total_size = if current.total_size > 0 {
                current.total_size
            } else {
                extract_clen_from_url(&current.url)
            };

            if total_size == 0 || total_size <= 512 * 1024 {
                let range = if total_size > 0 {
                    Some(format!("bytes=0-{}", total_size - 1))
                } else {
                    None
                };
                let res = if let Some(sig) = cancel.as_mut() {
                    tokio::select! {
                        biased;
                        _ = sig.cancelled() => return Err("Download superseded".to_string()),
                        r = self.fetch_upstream_with_retry(&current, range.as_deref()) => {
                            r.map_err(|e| e.message)?
                        }
                    }
                } else {
                    self.fetch_upstream_with_retry(&current, range.as_deref())
                        .await
                        .map_err(|e| e.message)?
                };
                if res.status().as_u16() == 403 && attempt < 3 {
                    current = self
                        .refresh_after_403(
                            &current,
                            &mut failed_clients,
                            preferred_codec,
                            format_pref,
                            hint,
                        )
                        .await
                        .map_err(|e| e.message)?;
                    continue;
                }
                if !res.status().is_success() {
                    return Err(format!("Upstream HTTP {}", res.status()));
                }
                let bytes = if let Some(sig) = cancel.as_mut() {
                    tokio::select! {
                        biased;
                        _ = sig.cancelled() => return Err("Download superseded".to_string()),
                        b = res.bytes() => b.map_err(|e| format!("Stream read: {e}"))?,
                    }
                } else {
                    res.bytes().await.map_err(|e| format!("Stream read: {e}"))?
                };
                return Ok(bytes.to_vec());
            }

            let chunk_size = (total_size / CONCURRENCY as u64).clamp(256 * 1024, 512 * 1024);
            let mut chunks = Vec::new();
            let mut start = 0u64;
            while start < total_size {
                let end = (start + chunk_size - 1).min(total_size - 1);
                chunks.push((start, end));
                start += chunk_size;
            }

            let num_chunks = chunks.len();
            let slot_buffers: Arc<Vec<StdMutex<Option<Bytes>>>> =
                Arc::new((0..num_chunks).map(|_| StdMutex::new(None)).collect());
            let shared_chunks = Arc::new(chunks);
            let cursor = Arc::new(AtomicUsize::new(0));
            let saw_403 = Arc::new(AtomicBool::new(false));
            let (cancel_tx, _) = watch::channel(false);
            let workers_n = num_chunks.min(CONCURRENCY);
            let parent_epoch = cancel.as_ref().and_then(|c| c.epoch_rx.clone());

            let mut workers = Vec::with_capacity(workers_n);
            for _ in 0..workers_n {
                let http = self.http.clone();
                let url = current.url.clone();
                let headers = current.headers.clone();
                let sb = slot_buffers.clone();
                let sc = shared_chunks.clone();
                let cur = cursor.clone();
                let flag_403 = saw_403.clone();
                let c_tx = cancel_tx.clone();
                let mut worker_cancel = CancelSignal::combined(
                    Some(flag_403.clone()),
                    Some(cancel_tx.subscribe()),
                    parent_epoch.clone(),
                );

                workers.push(tokio::spawn(async move {
                    loop {
                        if flag_403.load(Ordering::Acquire) {
                            return Err("Upstream HTTP 403".to_string());
                        }
                        if worker_cancel.is_cancelled() {
                            return Err("Download superseded".to_string());
                        }
                        let idx = cur.fetch_add(1, Ordering::Relaxed);
                        if idx >= sc.len() {
                            break;
                        }
                        let (s, e) = sc[idx];
                        let range = format!("bytes={s}-{e}");
                        match fetch_range_chunk_with_retry(
                            &http,
                            &url,
                            &headers,
                            Some(&range),
                            Some(&mut worker_cancel),
                        )
                        .await
                        {
                            Ok(ChunkFetchOutcome::Bytes { data: bytes, .. }) => {
                                *sb[idx].lock().unwrap_or_else(|err| err.into_inner()) =
                                    Some(bytes);
                            }
                            Ok(ChunkFetchOutcome::Forbidden) => {
                                flag_403.store(true, Ordering::Release);
                                c_tx.send_replace(true);
                                return Err("Upstream HTTP 403".to_string());
                            }
                            Ok(ChunkFetchOutcome::Eof) => {
                                return Err("Unexpected empty range chunk".to_string());
                            }
                            Err(e) => {
                                if flag_403.load(Ordering::Acquire) {
                                    return Err("Upstream HTTP 403".to_string());
                                }
                                return Err(e);
                            }
                        }
                    }
                    Ok::<(), String>(())
                }));
            }

            let mut batch_err: Option<String> = None;
            for w in workers {
                match w.await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if batch_err.is_none() {
                            batch_err = Some(e);
                        }
                    }
                    Err(e) => {
                        if batch_err.is_none() {
                            batch_err = Some(format!("Join error: {e}"));
                        }
                    }
                }
            }

            if let Some(err) = batch_err {
                if attempt < 3 && err == "Upstream HTTP 403" {
                    current = self
                        .refresh_after_403(
                            &current,
                            &mut failed_clients,
                            preferred_codec,
                            format_pref,
                            hint,
                        )
                        .await
                        .map_err(|e| e.message)?;
                    continue;
                }
                return Err(err);
            }

            let mut out = Vec::with_capacity(total_size as usize);
            for slot in slot_buffers.iter() {
                if let Some(b) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    out.extend_from_slice(&b);
                }
            }
            return Ok(out);
        }

        Err("Parallel download retries exhausted".to_string())
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_progressive_download(
        self: &Arc<Self>,
        resolved: ResolvedAudio,
        preferred_codec: String,
        format_pref: String,
        hint: TrackHint,
        needs_remux: bool,
        epoch: u64,
        is_bg_prefetch: bool,
    ) -> (Arc<ProgressiveState>, ProgressiveConsumerGuard) {
        let final_path = self.audio_disk_cache.file_path(&resolved.cache_filename);
        let video_id = resolved.original_id.clone();
        let part_path = PathBuf::from(format!("{}.{}.part", final_path.display(), now_ms()));
        let (progress_tx, _) = watch::channel((0u64, false, None));
        let (cancel_tx, _) = watch::channel(false);
        let new_state = Arc::new(ProgressiveState {
            final_path: final_path.clone(),
            part_path: part_path.clone(),
            video_id: video_id.clone(),
            epoch,
            is_bg_prefetch,
            needs_remux,
            remux_done: AtomicBool::new(!needs_remux),
            total_size: AtomicU64::new(resolved.total_size),
            downloaded_bytes: AtomicU64::new(0),
            done: AtomicBool::new(false),
            cleaned_up: AtomicBool::new(false),
            abort_flag: AtomicBool::new(false),
            cancel_tx,
            active_waiters: AtomicUsize::new(1),
            error: StdMutex::new(None),
            progress_tx,
        });

        let mut inserted_new = false;
        {
            let mut guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ActiveDownloadEntry::Progressive(existing)) = guard.get(&final_path) {
                if !existing.cleaned_up.load(Ordering::Acquire)
                    && !existing.abort_flag.load(Ordering::Acquire)
                    && !self.is_progressive_abandoned(existing)
                    && existing.error.lock().unwrap_or_else(|e| e.into_inner()).is_none()
                {
                    existing.active_waiters.fetch_add(1, Ordering::AcqRel);
                    let cg = ProgressiveConsumerGuard {
                        state: existing.clone(),
                    };
                    return (existing.clone(), cg);
                }
            }
            if !matches!(guard.get(&final_path), Some(ActiveDownloadEntry::Batch(_))) {
                guard.insert(
                    final_path.clone(),
                    ActiveDownloadEntry::Progressive(new_state.clone()),
                );
                inserted_new = true;
            }
        }
        let state = new_state;
        let consumer_guard = ProgressiveConsumerGuard {
            state: state.clone(),
        };
        if !inserted_new {
            // Avoid colliding with an active Batch download on the exact same final_path
            state.trigger_abort();
            *state.error.lock().unwrap_or_else(|e| e.into_inner()) =
                Some("Concurrent batch download active".to_string());
            let _ = state.progress_tx.send((0, false, Some("Concurrent batch download active".to_string())));
            return (state, consumer_guard);
        }

        let pipeline = self.clone();
        let st = state.clone();
        tokio::spawn(async move {
            let mut current = resolved;
            let mut failed_clients: Vec<String> = Vec::new();
            for attempt in 1..=3 {
                let run_res: Result<(), String> = async {
                    if st.abort_flag.load(Ordering::Acquire)
                        || pipeline.is_progressive_abandoned(&st)
                    {
                        st.trigger_abort();
                        return Err("Download superseded".to_string());
                    }

                    let mut head_cancel = CancelSignal::combined(
                        None,
                        Some(st.cancel_tx.subscribe()),
                        if st.is_bg_prefetch {
                            Some((pipeline.prefetch_epoch_tx.subscribe(), st.epoch))
                        } else {
                            None
                        },
                    );

                    let mut total_size = current.total_size;
                    if total_size == 0 {
                        total_size = extract_clen_from_url(&current.url);
                    }
                    let head_limit = if total_size > 512 * 1024 {
                        64 * 1024
                    } else {
                        0
                    };
                    let first_range = if head_limit > 0 {
                        Some(format!("bytes=0-{}", head_limit - 1))
                    } else if total_size > 0 {
                        Some(format!("bytes=0-{}", total_size - 1))
                    } else {
                        None
                    };

                    let head_res = tokio::select! {
                        biased;
                        _ = head_cancel.cancelled() => {
                            st.trigger_abort();
                            return Err("Download superseded".to_string());
                        }
                        res = pipeline.fetch_upstream_with_retry(&current, first_range.as_deref()) => {
                            res.map_err(|e| e.message)?
                        }
                    };

                    if head_res.status().as_u16() == 403 {
                        return Err("Upstream HTTP 403".to_string());
                    }
                    if !head_res.status().is_success() {
                        return Err(format!("Upstream HTTP {}", head_res.status()));
                    }

                    if st.total_size.load(Ordering::Relaxed) == 0 {
                        let parsed_len = head_res
                            .headers()
                            .get(header::CONTENT_RANGE)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|cr| cr.rsplit('/').next())
                            .and_then(|s| s.parse::<u64>().ok())
                            .or_else(|| {
                                head_res
                                    .headers()
                                    .get(header::CONTENT_LENGTH)
                                    .and_then(|v| v.to_str().ok())
                                    .and_then(|s| s.parse::<u64>().ok())
                            })
                            .unwrap_or(0);
                        if parsed_len > 0 {
                            st.total_size.store(parsed_len, Ordering::Relaxed);
                        }
                    }

                    let mut file = tokio::fs::File::create(&st.part_path)
                        .await
                        .map_err(|e| format!("Create part file: {e}"))?;
                    let mut head_stream = head_res.bytes_stream();
                    use futures::StreamExt;
                    loop {
                        let next_item = tokio::select! {
                            biased;
                            _ = head_cancel.cancelled() => {
                                st.trigger_abort();
                                return Err("Download superseded".to_string());
                            }
                            item = head_stream.next() => item,
                        };
                        let Some(chunk_res) = next_item else {
                            break;
                        };
                        if st.abort_flag.load(Ordering::Acquire)
                            || pipeline.is_progressive_abandoned(&st)
                        {
                            st.trigger_abort();
                            return Err("Download superseded".to_string());
                        }
                        let chunk = chunk_res.map_err(|e| format!("Head read: {e}"))?;
                        file.write_all(&chunk)
                            .await
                            .map_err(|e| format!("Part write: {e}"))?;
                        let now_bytes = st
                            .downloaded_bytes
                            .fetch_add(chunk.len() as u64, Ordering::Relaxed)
                            + chunk.len() as u64;
                        let _ = st.progress_tx.send((now_bytes, false, None));
                    }

                    let known_total = st.total_size.load(Ordering::Relaxed);
                    let downloaded_so_far = st.downloaded_bytes.load(Ordering::Relaxed);
                    if head_limit > 0 && known_total > downloaded_so_far {
                        let chunk_size = 512 * 1024u64;
                        let mut ranges = Vec::new();
                        let mut s = downloaded_so_far;
                        while s < known_total {
                            let e = (s + chunk_size - 1).min(known_total - 1);
                            ranges.push((s, e));
                            s += chunk_size;
                        }

                        let ready_chunks: Arc<Mutex<HashMap<usize, Bytes>>> =
                            Arc::new(Mutex::new(HashMap::new()));
                        let next_to_fetch = Arc::new(AtomicUsize::new(0));
                        let next_to_commit = Arc::new(AtomicUsize::new(0));
                        let commit_lock = Arc::new(Mutex::new(()));
                        let shared_file = Arc::new(Mutex::new(file));
                        let shared_ranges = Arc::new(ranges);
                        // Keep background prefetch gentle (2 workers) so it never starves foreground streaming.
                        let max_workers = if st.is_bg_prefetch { 2 } else { 5 };
                        let workers_n = shared_ranges.len().min(max_workers);

                        let mut workers = Vec::with_capacity(workers_n);
                        for _ in 0..workers_n {
                            let p_ref = pipeline.clone();
                            let http = pipeline.http.clone();
                            let url = current.url.clone();
                            let headers = current.headers.clone();
                            let sr = shared_ranges.clone();
                            let rc = ready_chunks.clone();
                            let ntf = next_to_fetch.clone();
                            let ntc = next_to_commit.clone();
                            let cl = commit_lock.clone();
                            let sf = shared_file.clone();
                            let st_ref = st.clone();
                            let mut worker_cancel = CancelSignal::combined(
                                None,
                                Some(st_ref.cancel_tx.subscribe()),
                                if st_ref.is_bg_prefetch {
                                    Some((p_ref.prefetch_epoch_tx.subscribe(), st_ref.epoch))
                                } else {
                                    None
                                },
                            );

                            workers.push(tokio::spawn(async move {
                                loop {
                                    if st_ref.abort_flag.load(Ordering::Acquire)
                                        || p_ref.is_progressive_abandoned(&st_ref)
                                    {
                                        st_ref.trigger_abort();
                                        return Err("Download superseded".to_string());
                                    }
                                    let idx = ntf.fetch_add(1, Ordering::Relaxed);
                                    if idx >= sr.len() {
                                        break;
                                    }
                                    let (rs, re) = sr[idx];
                                    let range = format!("bytes={rs}-{re}");
                                    let bytes = match fetch_range_chunk_with_retry(
                                        &http,
                                        &url,
                                        &headers,
                                        Some(&range),
                                        Some(&mut worker_cancel),
                                    )
                                    .await
                                    {
                                        Ok(ChunkFetchOutcome::Bytes { data: b, .. }) => b,
                                        Ok(ChunkFetchOutcome::Forbidden) => {
                                            st_ref.trigger_abort();
                                            return Err("Upstream HTTP 403".to_string());
                                        }
                                        Ok(ChunkFetchOutcome::Eof) => {
                                            st_ref.trigger_abort();
                                            return Err("Unexpected empty range chunk".to_string());
                                        }
                                        Err(e) => {
                                            st_ref.trigger_abort();
                                            return Err(e);
                                        }
                                    };
                                    {
                                        let mut map = rc.lock().await;
                                        map.insert(idx, bytes);
                                    }

                                    // Commit sequential chunks to disk file
                                    let _commit_guard = cl.lock().await;
                                    loop {
                                        let target_idx = ntc.load(Ordering::Relaxed);
                                        let maybe_buf = {
                                            let mut map = rc.lock().await;
                                            map.remove(&target_idx)
                                        };
                                        let Some(buf) = maybe_buf else {
                                            break;
                                        };
                                        {
                                            let mut fh = sf.lock().await;
                                            fh.write_all(&buf)
                                                .await
                                                .map_err(|e| format!("Part write: {e}"))?;
                                        }
                                        let now_b = st_ref
                                            .downloaded_bytes
                                            .fetch_add(buf.len() as u64, Ordering::Relaxed)
                                            + buf.len() as u64;
                                        let _ = st_ref.progress_tx.send((now_b, false, None));
                                        ntc.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                Ok::<(), String>(())
                            }));
                        }

                        let mut batch_err: Option<String> = None;
                        for w in workers {
                            match w.await {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    if batch_err.is_none() {
                                        batch_err = Some(e);
                                    }
                                }
                                Err(e) => {
                                    if batch_err.is_none() {
                                        batch_err = Some(format!("Worker join: {e}"));
                                    }
                                }
                            }
                        }
                        if let Some(err) = batch_err {
                            drop(shared_file);
                            return Err(err);
                        }
                        {
                            let mut fh = shared_file.lock().await;
                            fh.flush().await.map_err(|e| format!("Final flush: {e}"))?;
                        }
                        drop(shared_file);
                    } else {
                        file.flush().await.map_err(|e| format!("Final flush: {e}"))?;
                        drop(file);
                    }

                    if st.abort_flag.load(Ordering::Acquire)
                        || pipeline.is_progressive_abandoned(&st)
                    {
                        st.trigger_abort();
                        return Err("Download superseded".to_string());
                    }

                    if st.needs_remux {
                        let final_bytes = st.downloaded_bytes.load(Ordering::Relaxed);
                        st.total_size.store(final_bytes, Ordering::Relaxed);
                        st.done.store(true, Ordering::Release);
                        let _ = st.progress_tx.send((final_bytes, true, None));

                        if let Some(ff_path) =
                            pipeline.sidecars.binaries.read().await.ffmpeg_path.clone()
                        {
                            let fast_part =
                                PathBuf::from(format!("{}.{}.fast.m4a", st.final_path.display(), now_ms()));
                            if remux_to_faststart_m4a(&ff_path, &st.part_path, &fast_part)
                                .await
                                .is_ok()
                            {
                                let _ = rename_part_to_final(&fast_part, &st.final_path).await;
                            } else {
                                let _ = tokio::fs::remove_file(&fast_part).await;
                            }
                        }
                        st.remux_done.store(true, Ordering::Release);
                        let final_bytes = st.downloaded_bytes.load(Ordering::Relaxed);
                        let _ = st.progress_tx.send((final_bytes, true, None));
                        pipeline
                            .verified_cache_meta
                            .delete(&st.final_path.to_string_lossy());
                    } else {
                        rename_part_to_final(&st.part_path, &st.final_path).await?;
                        pipeline
                            .verified_cache_meta
                            .delete(&st.final_path.to_string_lossy());
                        let final_bytes = st.downloaded_bytes.load(Ordering::Relaxed);
                        st.total_size.store(final_bytes, Ordering::Relaxed);
                        st.done.store(true, Ordering::Release);
                        let _ = st.progress_tx.send((final_bytes, true, None));
                    }
                    let cache = pipeline.audio_disk_cache.clone();
                    tokio::spawn(async move { cache.prune_if_needed().await });
                    Ok(())
                }
                .await;

                match run_res {
                    Ok(()) => break,
                    Err(err) => {
                        let _ = tokio::fs::remove_file(&st.part_path).await;
                        let was_superseded = err == "Download superseded";
                        if !was_superseded && attempt < 3 && err == "Upstream HTTP 403" {
                            st.abort_flag.store(false, Ordering::Release);
                            st.cancel_tx.send_replace(false);
                            st.downloaded_bytes.store(0, Ordering::Relaxed);
                            if let Ok(refreshed) = pipeline
                                .refresh_after_403(
                                    &current,
                                    &mut failed_clients,
                                    &preferred_codec,
                                    &format_pref,
                                    &hint,
                                )
                                .await
                            {
                                current = refreshed;
                                continue;
                            }
                        }
                        *st.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(err.clone());
                        let b = st.downloaded_bytes.load(Ordering::Relaxed);
                        let _ = st.progress_tx.send((b, false, Some(err)));
                        break;
                    }
                }
            }

            // Remove from active_downloads BEFORE cleaning artifacts so no new consumer can attach to cleaned state
            {
                let mut guard = pipeline
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(ActiveDownloadEntry::Progressive(active)) = guard.get(&st.final_path) {
                    if Arc::ptr_eq(active, &st) {
                        guard.remove(&st.final_path);
                    }
                }
            }
            maybe_cleanup_progressive_artifacts(&st);
            pipeline.process_prefetch_queue();
        });

        (state, consumer_guard)
    }

    pub fn prefetch_track(
        self: &Arc<Self>,
        video_id: &str,
        format_pref: &str,
        user_agent: &str,
        hint: TrackHint,
        mode: PrefetchMode,
    ) -> bool {
        if !is_valid_video_id(video_id) {
            return false;
        }
        let preferred_codec = detect_preferred_codec(format_pref, user_agent);
        if self
            .find_disk_cached_by_video_id(video_id, preferred_codec, format_pref)
            .is_some()
        {
            return true;
        }

        let mode_label = match mode {
            PrefetchMode::Full => "full",
            PrefetchMode::Resolve => "resolve",
        };
        let key = format!("{mode_label}:{video_id}:{preferred_codec}");
        {
            let seen = self.prefetch_seen.lock().unwrap_or_else(|e| e.into_inner());
            if seen.contains(&key) {
                return true;
            }
        }

        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        if let Some(existing) = self
            .resolved_cache
            .get(&format!("{video_id}:{preferred_codec}:{mode_bucket}"))
        {
            if mode == PrefetchMode::Resolve
                || self.find_existing_cached_file(&existing, format_pref).is_some()
            {
                return true;
            }
        }

        {
            let mut q = self.prefetch_queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.len() > 20 {
                return false;
            }
            let mut seen = self.prefetch_seen.lock().unwrap_or_else(|e| e.into_inner());
            seen.insert(key);
            q.push_back(PrefetchItem {
                video_id: video_id.to_string(),
                preferred_codec: preferred_codec.to_string(),
                format_pref: format_pref.to_string(),
                hint,
                mode,
            });
        }

        self.process_prefetch_queue();
        true
    }

    fn process_prefetch_queue(self: &Arc<Self>) {
        loop {
            if self.active_prefetches.load(Ordering::Relaxed) >= PREFETCH_CONCURRENCY {
                return;
            }
            // Never contend with active foreground playback extraction or downloading
            let foreground_busy = {
                let resolves_busy = !self
                    .inflight_resolves
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                let downloads_busy = !self
                    .active_downloads
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                resolves_busy || downloads_busy
            };
            if foreground_busy {
                return;
            }
            let next_item = {
                let mut q = self.prefetch_queue.lock().unwrap_or_else(|e| e.into_inner());
                q.pop_front()
            };
            let Some(item) = next_item else {
                return;
            };

            let pipeline = self.clone();
            self.active_prefetches.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(async move {
                // Re-check foreground busy state inside task before fetching
                let busy = {
                    let resolves_busy = !pipeline
                        .inflight_resolves
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_empty();
                    let downloads_busy = !pipeline
                        .active_downloads
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_empty();
                    resolves_busy || downloads_busy
                };
                if busy {
                    let mut q = pipeline
                        .prefetch_queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    q.push_front(item);
                    pipeline.active_prefetches.fetch_sub(1, Ordering::Relaxed);
                    return;
                }

                let mode_label = match item.mode {
                    PrefetchMode::Full => "full",
                    PrefetchMode::Resolve => "resolve",
                };
                let seen_key = format!(
                    "{mode_label}:{}:{}",
                    item.video_id, item.preferred_codec
                );
                let item_epoch = pipeline.prefetch_epoch.load(Ordering::Acquire);
                let mut resolve_cancel = CancelSignal::from_epoch_rx(
                    pipeline.prefetch_epoch_tx.subscribe(),
                    item_epoch,
                );

                let resolve_fut = async {
                    if item.mode == PrefetchMode::Resolve {
                        pipeline
                            .resolve_audio_fast_only(
                                &item.video_id,
                                &item.preferred_codec,
                                &item.format_pref,
                                &item.hint,
                            )
                            .await
                    } else {
                        pipeline
                            .resolve_audio(
                                &item.video_id,
                                &item.preferred_codec,
                                &item.format_pref,
                                &item.hint,
                                false,
                            )
                            .await
                    }
                };
                let resolve_res = tokio::select! {
                    biased;
                    _ = resolve_cancel.cancelled() => Err(StreamError::internal("Prefetch superseded")),
                    res = resolve_fut => res,
                };

                if pipeline.prefetch_epoch.load(Ordering::Acquire) == item_epoch {
                    if let Ok(resolved) = resolve_res {
                        let ffmpeg_available =
                            pipeline.sidecars.binaries.read().await.ffmpeg_path.is_some();
                        let use_fast_hls = should_use_fast_hls(
                            &resolved,
                            &item.format_pref,
                            &item.preferred_codec,
                            ffmpeg_available,
                        );
                        let mut completed_ok = true;
                        if item.mode == PrefetchMode::Full
                            && pipeline
                                .find_existing_cached_file(&resolved, &item.format_pref)
                                .is_none()
                        {
                            if use_fast_hls && (resolved.duration == 0 || resolved.duration <= 1500)
                            {
                                let pref_cancel = CancelSignal::from_epoch_rx(
                                    pipeline.prefetch_epoch_tx.subscribe(),
                                    item_epoch,
                                );
                                completed_ok = pipeline
                                    .download_fast_hls_to_cache(&resolved, Some(pref_cancel), true)
                                    .await
                                    .is_ok();
                            } else if resolved.total_size > 0
                                && resolved.total_size <= PROGRESSIVE_CACHE_THRESHOLD_BYTES
                                && (resolved.ext != "m4a" || ffmpeg_available)
                            {
                                let needs_remux = resolved.ext == "m4a" && ffmpeg_available;
                                let (state, _consumer_guard) = pipeline
                                    .start_progressive_download(
                                        resolved,
                                        item.preferred_codec.clone(),
                                        item.format_pref.clone(),
                                        item.hint.clone(),
                                        needs_remux,
                                        item_epoch,
                                        true,
                                    )
                                    .await;
                                let mut rx = state.progress_tx.subscribe();
                                let mut epoch_rx = pipeline.prefetch_epoch_tx.subscribe();
                                loop {
                                    if pipeline.prefetch_epoch.load(Ordering::Acquire)
                                        != item_epoch
                                    {
                                        state.trigger_abort();
                                        completed_ok = false;
                                        break;
                                    }
                                    let (_, done, err) = rx.borrow_and_update().clone();
                                    if done {
                                        break;
                                    }
                                    if err.is_some() {
                                        completed_ok = false;
                                        break;
                                    }
                                    tokio::select! {
                                        biased;
                                        _ = epoch_rx.changed() => {
                                            if *epoch_rx.borrow_and_update() != item_epoch {
                                                state.trigger_abort();
                                                completed_ok = false;
                                                break;
                                            }
                                        }
                                        res = rx.changed() => {
                                            if res.is_err() {
                                                completed_ok = false;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if completed_ok
                            && pipeline.prefetch_epoch.load(Ordering::Acquire) == item_epoch
                        {
                            pipeline
                                .telemetry
                                .prefetched_count
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }

                {
                    let mut seen = pipeline
                        .prefetch_seen
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    seen.remove(&seen_key);
                }
                pipeline.active_prefetches.fetch_sub(1, Ordering::Relaxed);
                pipeline.process_prefetch_queue();
            });
        }
    }

    pub async fn ensure_audio_file_for_mp3(
        self: &Arc<Self>,
        video_id: &str,
        hint: &TrackHint,
    ) -> Result<(PathBuf, ResolvedAudio, bool), StreamError> {
        if let Some(hit) = self.find_disk_cached_by_video_id(video_id, "opus", "auto") {
            let resolved = self
                .resolved_cache
                .get(&format!("{video_id}:opus:std"))
                .unwrap_or_else(|| ResolvedAudio {
                    original_id: video_id.to_string(),
                    resolved_id: hit.resolved_id.clone(),
                    used_fallback: false,
                    title: hint.title.clone().unwrap_or_default(),
                    artist: hint.artist.clone().unwrap_or_default(),
                    album: String::new(),
                    duration: hint.duration_seconds.unwrap_or(0),
                    thumbnail: String::new(),
                    format_id: String::new(),
                    ext: String::new(),
                    acodec: hit.acodec.clone(),
                    abr: hit.abr,
                    asr: 48000,
                    mime_type: hit.mime_type.clone(),
                    total_size: hit.size,
                    url: String::new(),
                    headers: HashMap::new(),
                    available_at_ms: 0,
                    expires_at_ms: 0,
                    cache_filename: String::new(),
                    hls: None,
                    client_used: String::new(),
                });
            return Ok((hit.file_path, resolved, false));
        }

        let resolved = self
            .resolve_audio(video_id, "opus", "auto", hint, false)
            .await?;
        if let Some(existing) = self.find_existing_cached_file(&resolved, "auto") {
            self.audio_disk_cache.touch(&existing.file_path).await;
            return Ok((existing.file_path, resolved, false));
        }

        if resolved.hls.is_some()
            && resolved.available_at_ms.saturating_sub(now_ms()) > 1500
            && (resolved.duration == 0 || resolved.duration <= 1500)
        {
            if let Ok(hls_file) = self.download_fast_hls_to_cache(&resolved, None, false).await {
                return Ok((hls_file, resolved, false));
            }
        }

        if resolved.total_size > 0 && resolved.total_size <= PROGRESSIVE_CACHE_THRESHOLD_BYTES {
            let ffmpeg_available = self.sidecars.binaries.read().await.ffmpeg_path.is_some();
            let needs_remux = resolved.ext == "m4a" && ffmpeg_available;
            let epoch = self.foreground_epoch.load(Ordering::Acquire);
            let (state, _consumer_guard) = self
                .start_progressive_download(
                    resolved.clone(),
                    "opus".to_string(),
                    "auto".to_string(),
                    hint.clone(),
                    needs_remux,
                    epoch,
                    false,
                )
                .await;
            let mut rx = state.progress_tx.subscribe();
            loop {
                let (_, done, err) = rx.borrow_and_update().clone();
                if done && (!needs_remux || state.remux_done.load(Ordering::Acquire)) {
                    if state.final_path.exists() {
                        return Ok((state.final_path.clone(), resolved, false));
                    }
                    if state.part_path.exists() {
                        return Ok((state.part_path.clone(), resolved, false));
                    }
                }
                if let Some(msg) = err {
                    return Err(StreamError::internal(msg));
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
            if state.final_path.exists() {
                return Ok((state.final_path.clone(), resolved, false));
            }
            return Err(StreamError::internal("Download aborted"));
        }

        let temp_path = self.cfg.audio_cache_dir.join(format!(
            "mp3src_{}_{}.{}",
            sanitize_token(&resolved.resolved_id, "src"),
            now_ms(),
            sanitize_token(&resolved.ext, "webm")
        ));
        let mut active = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        let mut upstream = self.fetch_upstream_with_retry(&active, None).await?;
        for _ in 0..2 {
            if upstream.status().as_u16() != 403 {
                break;
            }
            active = self
                .refresh_after_403(&active, &mut failed_clients, "opus", "auto", hint)
                .await?;
            upstream = self.fetch_upstream_with_retry(&active, None).await?;
        }
        if !upstream.status().is_success() {
            return Err(StreamError::internal(format!(
                "Failed to fetch source audio (HTTP {})",
                upstream.status()
            )));
        }
        let mut file = tokio::fs::File::create(&temp_path)
            .await
            .map_err(|e| StreamError::internal(format!("Create temp audio: {e}")))?;
        let mut bs = upstream.bytes_stream();
        use futures::StreamExt;
        while let Some(chunk_res) = bs.next().await {
            let chunk = chunk_res
                .map_err(|e| StreamError::internal(format!("Source audio read: {e}")))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| StreamError::internal(format!("Temp audio write: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| StreamError::internal(format!("Temp audio flush: {e}")))?;

        Ok((temp_path, active, true))
    }

    pub async fn clear_audio_cache(&self) -> ClearCacheStats {
        self.resolved_cache.clear();
        self.fallback_id_map.clear();
        self.verified_cache_meta.clear();
        self.mp4_init_cache.clear();
        {
            self.last_touch_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.prefetch_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.prefetch_seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }

        let mut exclude_paths = HashSet::new();
        {
            let guard = self
                .active_downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (final_path, entry) in guard.iter() {
                exclude_paths.insert(final_path.clone());
                if let ActiveDownloadEntry::Progressive(st) = entry {
                    exclude_paths.insert(st.part_path.clone());
                }
            }
        }
        self.audio_disk_cache.clear_all(&exclude_paths).await
    }

    pub async fn get_stats(&self) -> PipelineStats {
        let audio_disk_cache = self.audio_disk_cache.get_stats().await;
        let last_streams: Vec<StreamLogEntry> = self
            .telemetry
            .last_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let prefetch_queue_length = self
            .prefetch_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        let active_downloads = self
            .active_downloads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();

        PipelineStats {
            cache_hits: self.telemetry.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.telemetry.cache_misses.load(Ordering::Relaxed),
            fast_hls_count: self.telemetry.fast_hls_count.load(Ordering::Relaxed),
            fast_seek_bypass_count: self.telemetry.fast_seek_bypass_count.load(Ordering::Relaxed),
            prefetched_count: self.telemetry.prefetched_count.load(Ordering::Relaxed),
            fallbacks_used: self.telemetry.fallbacks_used.load(Ordering::Relaxed),
            bytes_streamed: self.telemetry.bytes_streamed.load(Ordering::Relaxed),
            active_streams: self.telemetry.active_streams.load(Ordering::Relaxed),
            last_streams,
            prefetch_queue_length,
            active_prefetches: self.active_prefetches.load(Ordering::Relaxed),
            active_downloads,
            worker_running: self.ytdlp.is_ready().await,
            resolved_cache: self.resolved_cache.stats(),
            audio_disk_cache,
        }
    }

    fn maybe_touch_disk_cache(&self, file_path: &Path) {
        let now = now_ms();
        let should_touch = {
            let mut guard = self.last_touch_at.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.get(file_path).copied().unwrap_or(0);
            if now.saturating_sub(prev) > 60_000 {
                guard.insert(file_path.to_path_buf(), now);
                true
            } else {
                false
            }
        };
        if should_touch {
            let cache = self.audio_disk_cache.clone();
            let owned = file_path.to_path_buf();
            tokio::spawn(async move {
                cache.touch(&owned).await;
            });
        }
    }
}

fn mode_hint_response(mode: &str) -> Response {
    let mut headers = HeaderMap::new();
    set_custom_header(&mut headers, "x-mymuse-mode", mode);
    set_header(&mut headers, header::CACHE_CONTROL, "no-store");
    (StatusCode::NO_CONTENT, headers, Body::empty()).into_response()
}

fn set_pcm_response_headers(
    headers: &mut HeaderMap,
    sample_rate: u32,
    pipeline_label: &str,
    duration_secs: f64,
) {
    set_header(headers, header::CONTENT_TYPE, "application/octet-stream");
    set_header(headers, header::CACHE_CONTROL, "no-store");
    set_custom_header(headers, "x-mymuse-mode", "pcm-f32le");
    set_custom_header(headers, "x-mymuse-pcm-rate", &sample_rate.to_string());
    set_custom_header(headers, "x-mymuse-pcm-channels", "2");
    set_custom_header(headers, "x-mymuse-pipeline", pipeline_label);
    if duration_secs > 0.0 {
        set_custom_header(headers, "x-mymuse-duration", &format!("{duration_secs:.3}"));
    }
}

fn spawn_ffmpeg_pipe(
    ffmpeg_path: &Path,
    input_args: &[&str],
    output_args: &[&str],
    with_stdin: bool,
) -> Result<
    (
        tokio::process::Child,
        Option<tokio::process::ChildStdin>,
        tokio::process::ChildStdout,
    ),
    String,
> {
    let mut cmd = tokio::process::Command::new(ffmpeg_path);
    cmd.kill_on_drop(true);
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(input_args)
        .args(output_args)
        .stdin(if with_stdin {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    configure_background_command(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| format!("ffmpeg spawn: {e}"))?;
    let stdin = if with_stdin {
        Some(
            child
                .stdin
                .take()
                .ok_or_else(|| "ffmpeg stdin missing".to_string())?,
        )
    } else {
        None
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout missing".to_string())?;
    Ok((child, stdin, stdout))
}

fn spawn_ffmpeg_stdout_reader(
    mut child: tokio::process::Child,
    mut stdout: tokio::process::ChildStdout,
    tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
    mut out_cancel: CancelSignal,
    cancelled_flag: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            if out_cancel.is_cancelled() {
                break;
            }
            let read_res = tokio::select! {
                biased;
                _ = out_cancel.cancelled() => break,
                res = stdout.read(&mut buf) => res,
            };
            match read_res {
                Ok(0) => break,
                Ok(n) => {
                    let send_ok = tokio::select! {
                        biased;
                        _ = out_cancel.cancelled() => false,
                        res = tx.send(Ok(Bytes::copy_from_slice(&buf[..n]))) => res.is_ok(),
                    };
                    if !send_ok {
                        cancelled_flag.store(true, Ordering::Release);
                        break;
                    }
                }
                Err(e) => {
                    if !out_cancel.is_cancelled() {
                        let _ = tx.send(Err(e)).await;
                    }
                    break;
                }
            }
        }
        let _ = child.kill().await;
    });
}

async fn recv_first_live_chunk(
    rx: &mut tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
    cancel: &mut CancelSignal,
    label: &str,
) -> Result<Bytes, String> {
    let recv_res = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("Download superseded".to_string()),
        res = timeout(Duration::from_secs(12), rx.recv()) => res,
    };
    match recv_res {
        Ok(Some(Ok(bytes))) if !bytes.is_empty() => Ok(bytes),
        Ok(Some(Err(e))) => Err(format!("{label}: {e}")),
        Ok(_) => Err(format!("{label} produced empty stream")),
        Err(_) => Err(format!("{label} timed out before first audio chunk")),
    }
}

fn mse_codec_mime(acodec: &str) -> String {
    let trimmed = acodec.trim();
    if trimmed.starts_with("mp4a.") {
        format!("audio/mp4; codecs=\"{trimmed}\"")
    } else {
        "audio/mp4; codecs=\"mp4a.40.2\"".to_string()
    }
}

enum ChunkFetchOutcome {
    Bytes {
        data: Bytes,
        total_size: Option<u64>,
    },
    Forbidden,
    Eof,
}

#[derive(Clone)]
struct CancelSignal {
    flag: Option<Arc<AtomicBool>>,
    cancel_rx: Option<watch::Receiver<bool>>,
    epoch_rx: Option<(watch::Receiver<u64>, u64)>,
}

impl CancelSignal {
    fn from_epoch_rx(rx: watch::Receiver<u64>, expected: u64) -> Self {
        Self {
            flag: None,
            cancel_rx: None,
            epoch_rx: Some((rx, expected)),
        }
    }

    fn combined(
        flag: Option<Arc<AtomicBool>>,
        cancel_rx: Option<watch::Receiver<bool>>,
        epoch_rx: Option<(watch::Receiver<u64>, u64)>,
    ) -> Self {
        Self {
            flag,
            cancel_rx,
            epoch_rx,
        }
    }

    fn is_cancelled(&self) -> bool {
        if self.flag.as_ref().is_some_and(|f| f.load(Ordering::Acquire)) {
            return true;
        }
        if self.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            return true;
        }
        if self
            .epoch_rx
            .as_ref()
            .is_some_and(|(rx, expected)| *rx.borrow() != *expected)
        {
            return true;
        }
        false
    }

    async fn wait_cancel_rx(rx: &mut Option<watch::Receiver<bool>>) {
        match rx {
            Some(r) => loop {
                if *r.borrow_and_update() {
                    return;
                }
                if r.changed().await.is_err() {
                    return;
                }
            },
            None => std::future::pending().await,
        }
    }

    async fn wait_epoch_rx(rx: &mut Option<(watch::Receiver<u64>, u64)>) {
        match rx {
            Some((r, expected)) => loop {
                if *r.borrow_and_update() != *expected {
                    return;
                }
                if r.changed().await.is_err() {
                    return;
                }
            },
            None => std::future::pending().await,
        }
    }

    async fn cancelled(&mut self) {
        if self.is_cancelled() {
            return;
        }
        tokio::select! {
            _ = Self::wait_cancel_rx(&mut self.cancel_rx) => {}
            _ = Self::wait_epoch_rx(&mut self.epoch_rx) => {}
        }
    }
}

async fn fetch_range_chunk_with_retry(
    http: &Client,
    url: &str,
    headers: &HashMap<String, String>,
    range_header: Option<&str>,
    mut cancel: Option<&mut CancelSignal>,
) -> Result<ChunkFetchOutcome, String> {
    let mut last_err = String::from("Range chunk failed");
    for retry in 0..3 {
        if cancel.as_deref().is_some_and(CancelSignal::is_cancelled) {
            return Err("Download superseded".to_string());
        }
        let mut req = http.get(url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(range) = range_header {
            req = req.header(header::RANGE, range);
        }
        let send_res = if let Some(sig) = cancel.as_deref_mut() {
            tokio::select! {
                biased;
                _ = sig.cancelled() => return Err("Download superseded".to_string()),
                res = timeout(Duration::from_secs(15), req.send()) => res,
            }
        } else {
            timeout(Duration::from_secs(15), req.send()).await
        };
        match send_res {
            Ok(Ok(res)) => {
                let code = res.status().as_u16();
                if code == 403 {
                    return Ok(ChunkFetchOutcome::Forbidden);
                }
                if code == 416 {
                    return Ok(ChunkFetchOutcome::Eof);
                }
                if res.status().is_server_error() || code == 429 {
                    last_err = format!("Upstream HTTP {code}");
                } else if !res.status().is_success() {
                    return Err(format!("Upstream HTTP {code}"));
                } else {
                    let total_size = res
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range_total)
                        .or_else(|| {
                            if code == 200 && range_header.is_none() {
                                res.headers()
                                    .get(header::CONTENT_LENGTH)
                                    .and_then(|v| v.to_str().ok())
                                    .and_then(|s| s.trim().parse::<u64>().ok())
                            } else {
                                None
                            }
                        });
                    let bytes_res = if let Some(sig) = cancel.as_deref_mut() {
                        tokio::select! {
                            biased;
                            _ = sig.cancelled() => return Err("Download superseded".to_string()),
                            res = res.bytes() => res,
                        }
                    } else {
                        res.bytes().await
                    };
                    match bytes_res {
                        Ok(b) => {
                            return Ok(ChunkFetchOutcome::Bytes {
                                data: b,
                                total_size,
                            });
                        }
                        Err(e) => last_err = format!("Range bytes: {e}"),
                    }
                }
            }
            Ok(Err(e)) => last_err = format!("Range chunk: {e}"),
            Err(_) => last_err = "Range chunk headers timed out".to_string(),
        }
        if retry < 2 {
            let backoff = Duration::from_millis(200 * (retry as u64 + 1));
            if let Some(sig) = cancel.as_deref_mut() {
                tokio::select! {
                    biased;
                    _ = sig.cancelled() => return Err("Download superseded".to_string()),
                    _ = tokio::time::sleep(backoff) => {}
                }
            } else {
                tokio::time::sleep(backoff).await;
            }
        }
    }
    Err(last_err)
}

fn parse_content_range_total(raw: &str) -> Option<u64> {
    raw.trim()
        .strip_prefix("bytes ")?
        .rsplit('/')
        .next()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn parse_content_range_bounds(raw: &str) -> Option<(u64, u64)> {
    let rest = raw.trim().strip_prefix("bytes ")?;
    let range_part = rest.split('/').next()?;
    let (s_str, e_str) = range_part.split_once('-')?;
    let start = s_str.trim().parse::<u64>().ok()?;
    let end = e_str.trim().parse::<u64>().ok()?;
    if start <= end {
        Some((start, end))
    } else {
        None
    }
}

fn read_be_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn read_be_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn read_be_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn parse_mp4_box_header(data: &[u8], pos: usize) -> Option<(u64, [u8; 4], usize)> {
    let size32 = read_be_u32(data, pos)?;
    let box_type: [u8; 4] = data.get(pos + 4..pos + 8)?.try_into().ok()?;
    if size32 == 1 {
        let ext_size = read_be_u64(data, pos + 8)?;
        if ext_size < 16 {
            return None;
        }
        Some((ext_size, box_type, 16))
    } else if size32 == 0 {
        Some(((data.len().saturating_sub(pos)) as u64, box_type, 8))
    } else if size32 >= 8 {
        Some((size32 as u64, box_type, 8))
    } else {
        None
    }
}

fn moov_contains_mvex(moov_body: &[u8]) -> bool {
    let mut off = 0usize;
    while off + 8 <= moov_body.len() {
        let Some((box_size, box_type, _)) = parse_mp4_box_header(moov_body, off) else {
            break;
        };
        if &box_type == b"mvex" {
            return true;
        }
        let step = box_size as usize;
        if step < 8 || off.saturating_add(step) > moov_body.len() {
            break;
        }
        off += step;
    }
    false
}

fn parse_sidx_segments(sidx_body: &[u8], sidx_end_offset: u64) -> (Vec<SidxSegment>, f64) {
    let Some(version) = sidx_body.first().copied() else {
        return (Vec::new(), 0.0);
    };
    let Some(timescale) = read_be_u32(sidx_body, 8) else {
        return (Vec::new(), 0.0);
    };
    if timescale == 0 {
        return (Vec::new(), 0.0);
    }
    let (earliest_pts, first_offset, mut c) = if version == 0 {
        let Some(ept) = read_be_u32(sidx_body, 12) else {
            return (Vec::new(), 0.0);
        };
        let Some(fo) = read_be_u32(sidx_body, 16) else {
            return (Vec::new(), 0.0);
        };
        (ept as u64, fo as u64, 20usize)
    } else {
        let Some(ept) = read_be_u64(sidx_body, 12) else {
            return (Vec::new(), 0.0);
        };
        let Some(fo) = read_be_u64(sidx_body, 20) else {
            return (Vec::new(), 0.0);
        };
        (ept, fo, 28usize)
    };
    let Some(ref_count) = read_be_u16(sidx_body, c + 2) else {
        return (Vec::new(), 0.0);
    };
    c += 4;

    let mut segments = Vec::with_capacity(ref_count as usize);
    let mut cur_offset = sidx_end_offset.saturating_add(first_offset);
    let mut cur_time = earliest_pts;
    for _ in 0..ref_count {
        let Some(w0) = read_be_u32(sidx_body, c) else {
            break;
        };
        let Some(dur) = read_be_u32(sidx_body, c + 4) else {
            break;
        };
        if c + 12 > sidx_body.len() {
            break;
        }
        let ref_type = (w0 >> 31) & 1;
        let ref_size = (w0 & 0x7FFF_FFFF) as u64;
        if ref_type == 0 {
            segments.push(SidxSegment {
                byte_offset: cur_offset,
                start_secs: cur_time as f64 / timescale as f64,
            });
        }
        cur_offset = cur_offset.saturating_add(ref_size);
        cur_time = cur_time.saturating_add(dur as u64);
        c += 12;
    }
    let total_secs = cur_time as f64 / timescale as f64;
    (segments, total_secs)
}

/// Parses ISO BMFF init boxes (`ftyp` + `moov`), checks `mvex` (fragmented MP4), and extracts `sidx` seek index.
fn parse_mp4_init_and_sidx(data: &[u8]) -> Mp4InitIndex {
    let mut init_buf = Vec::new();
    let mut is_fmp4 = false;
    let mut has_sidx = false;
    let mut sidx_end_offset = 0u64;
    let mut segments = Vec::new();
    let mut duration_secs = 0.0f64;

    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let Some((box_size, box_type, hdr_len)) = parse_mp4_box_header(data, pos) else {
            break;
        };
        if &box_type == b"moof" || &box_type == b"mdat" {
            break;
        }
        let end_u64 = (pos as u64).saturating_add(box_size);
        if &box_type == b"sidx" {
            has_sidx = true;
            sidx_end_offset = end_u64;
            if end_u64 <= data.len() as u64 {
                let sidx_body = &data[pos + hdr_len..end_u64 as usize];
                let (parsed_segs, total_secs) = parse_sidx_segments(sidx_body, end_u64);
                segments = parsed_segs;
                duration_secs = total_secs;
            }
            if end_u64 > data.len() as u64 {
                break;
            }
            pos = end_u64 as usize;
            continue;
        }

        if end_u64 > data.len() as u64 {
            break;
        }
        let end = end_u64 as usize;
        if &box_type == b"ftyp" || &box_type == b"moov" {
            init_buf.extend_from_slice(&data[pos..end]);
            if &box_type == b"moov" {
                is_fmp4 = moov_contains_mvex(&data[pos + hdr_len..end]);
            }
        }
        pos = end;
    }

    if !is_fmp4 {
        // Fallback check across full head probe in case `moov` exceeded initial buffer boundary
        is_fmp4 = data.windows(4).any(|w| w == b"mvex");
    }

    Mp4InitIndex {
        init_bytes: Bytes::from(init_buf),
        head_bytes: Bytes::new(),
        total_size: 0,
        duration_secs,
        is_fmp4,
        has_sidx,
        sidx_end_offset,
        segments,
    }
}

fn lookup_sidx_seek(segments: &[SidxSegment], target_secs: u64) -> Option<(u64, f64)> {
    if segments.is_empty() {
        return None;
    }
    let target = target_secs as f64;
    let idx = segments.partition_point(|seg| seg.start_secs <= target);
    let chosen = if idx == 0 { 0 } else { idx - 1 };
    let seg = &segments[chosen];
    Some((seg.byte_offset, seg.start_secs))
}

fn maybe_cleanup_progressive_artifacts(state: &Arc<ProgressiveState>) {
    let ready_to_clean = state.done.load(Ordering::Acquire)
        && state.active_waiters.load(Ordering::Acquire) == 0
        && (!state.needs_remux || state.remux_done.load(Ordering::Acquire));

    if ready_to_clean && !state.cleaned_up.swap(true, Ordering::AcqRel) && state.needs_remux {
        let part = state.part_path.clone();
        tokio::spawn(async move {
            let _ = tokio::fs::remove_file(&part).await;
        });
    }
}

async fn rename_part_to_final(part_path: &Path, final_path: &Path) -> Result<(), String> {
    if tokio::fs::rename(part_path, final_path).await.is_ok() {
        return Ok(());
    }
    // Fallback copy+remove in case cross-handle sharing prevented direct rename
    tokio::fs::copy(part_path, final_path)
        .await
        .map_err(|e| format!("Final copy failed: {e}"))?;
    let _ = tokio::fs::remove_file(part_path).await;
    Ok(())
}

async fn fetch_segment_with_retry(
    http: &Client,
    url: &str,
    headers: &HashMap<String, String>,
    mut cancel: Option<&mut CancelSignal>,
) -> Result<Bytes, String> {
    let mut last_err = String::from("HLS segment failed");
    for retry in 0..3 {
        if cancel.as_deref().is_some_and(CancelSignal::is_cancelled) {
            return Err("Download superseded".to_string());
        }
        let mut req = http.get(url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let send_res = if let Some(sig) = cancel.as_deref_mut() {
            tokio::select! {
                biased;
                _ = sig.cancelled() => return Err("Download superseded".to_string()),
                res = timeout(Duration::from_secs(12), req.send()) => res,
            }
        } else {
            timeout(Duration::from_secs(12), req.send()).await
        };
        match send_res {
            Ok(Ok(res)) if res.status().is_success() => {
                let bytes_res = if let Some(sig) = cancel.as_deref_mut() {
                    tokio::select! {
                        biased;
                        _ = sig.cancelled() => return Err("Download superseded".to_string()),
                        res = res.bytes() => res,
                    }
                } else {
                    res.bytes().await
                };
                match bytes_res {
                    Ok(b) => return Ok(b),
                    Err(e) => last_err = format!("HLS segment bytes: {e}"),
                }
            }
            Ok(Ok(res)) => last_err = format!("HLS segment HTTP {}", res.status()),
            Ok(Err(e)) => last_err = format!("HLS segment fetch: {e}"),
            Err(_) => last_err = "HLS segment headers timed out".to_string(),
        }
        if retry < 2 {
            let backoff = Duration::from_millis(200 * (retry as u64 + 1));
            if let Some(sig) = cancel.as_deref_mut() {
                tokio::select! {
                    biased;
                    _ = sig.cancelled() => return Err("Download superseded".to_string()),
                    _ = tokio::time::sleep(backoff) => {}
                }
            } else {
                tokio::time::sleep(backoff).await;
            }
        }
    }
    Err(last_err)
}

async fn remux_to_faststart_m4a(
    ffmpeg_path: &Path,
    input_path: &Path,
    output_path: &Path,
) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(ffmpeg_path);
    cmd.kill_on_drop(true);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input_path)
        .args(["-c:a", "copy", "-movflags", "+faststart"])
        .arg(output_path);
    configure_background_command(&mut cmd);

    let output = timeout(Duration::from_secs(60), cmd.output())
        .await
        .map_err(|_| "Remux faststart timed out".to_string())?
        .map_err(|e| format!("Remux spawn failed: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(format!(
            "Remux faststart failed ({}): {stderr}",
            output.status
        ))
    }
}

pub fn is_valid_video_id(id: &str) -> bool {
    static VIDEO_ID_RE: once_cell::sync::Lazy<Regex> =
        once_cell::sync::Lazy::new(|| Regex::new(r"^[a-zA-Z0-9_-]{6,20}$").unwrap());
    VIDEO_ID_RE.is_match(id)
}

pub fn detect_preferred_codec(format_pref: &str, user_agent: &str) -> &'static str {
    if format_pref == "opus" {
        return "opus";
    }
    if format_pref == "aac" {
        return "aac";
    }
    let ua_lower = user_agent.to_ascii_lowercase();
    let is_chromium_or_fx = ua_lower.contains("chrome")
        || ua_lower.contains("chromium")
        || ua_lower.contains("edg")
        || ua_lower.contains("firefox")
        || ua_lower.contains("opr");
    let is_apple_webkit = ua_lower.contains("safari")
        || (ua_lower.contains("applewebkit") && ua_lower.contains("macintosh"));

    if is_apple_webkit && !is_chromium_or_fx {
        "aac"
    } else if cfg!(target_os = "macos") && !is_chromium_or_fx {
        "aac"
    } else {
        "opus"
    }
}

pub fn should_use_fast_hls(
    resolved: &ResolvedAudio,
    format_pref: &str,
    preferred_codec: &str,
    ffmpeg_available: bool,
) -> bool {
    if !ffmpeg_available {
        return false;
    }
    let Some(hls) = resolved.hls.as_ref() else {
        return false;
    };
    // When only an HLS manifest is available (no direct adaptive stream), never fall back to raw proxy
    let is_hls_primary = hls.url == resolved.url
        || (resolved.total_size == 0 && resolved.url.contains(".m3u8"));
    if is_hls_primary {
        return true;
    }
    let normal_duration = resolved.duration == 0 || resolved.duration <= 1500;
    if !normal_duration {
        return false;
    }

    let gate_remaining = resolved.available_at_ms.saturating_sub(now_ms());
    if format_pref == "turbo" {
        if preferred_codec == "opus" && resolved.ext == "webm" && gate_remaining <= 900 {
            return false;
        }
        return resolved.ext != "m4a" || resolved.total_size == 0 || gate_remaining > 1000;
    }

    (format_pref == "auto" || preferred_codec == "aac")
        && (resolved.ext != "m4a" || resolved.total_size == 0 || gate_remaining > 1000)
}

fn pick_audio_formats_for_mode(
    formats: &[AudioFormatInfo],
    preferred_codec: &str,
    format_pref: &str,
) -> (Option<AudioFormatInfo>, Option<AudioFormatInfo>) {
    if formats.is_empty() {
        return (None, None);
    }

    let prefer_fast_bitrate = format_pref == "turbo";
    let by_best_quality = |a: &&AudioFormatInfo, b: &&AudioFormatInfo| {
        if prefer_fast_bitrate {
            // In Turbo mode, prefer crisp 110-165kbps streams over heavy 256kbps to cut download time in half
            let a_fast = a.abr >= 100.0 && a.abr <= 170.0;
            let b_fast = b.abr >= 100.0 && b.abr <= 170.0;
            if a_fast != b_fast {
                return b_fast.cmp(&a_fast);
            }
        }
        let abr_diff = (b.abr - a.abr).abs();
        if abr_diff >= 3.0 {
            return b.abr.partial_cmp(&a.abr).unwrap_or(std::cmp::Ordering::Equal);
        }
        match a.is_drc.cmp(&b.is_drc) {
            std::cmp::Ordering::Equal => {}
            ord => return ord, // non-DRC (false) beats DRC (true)
        }
        match b.asr.cmp(&a.asr) {
            std::cmp::Ordering::Equal => {}
            ord => return ord,
        }
        b.abr
            .partial_cmp(&a.abr)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.filesize.cmp(&a.filesize))
    };

    let mut direct_list: Vec<&AudioFormatInfo> = formats
        .iter()
        .filter(|f| f.protocol != "m3u8_native")
        .collect();
    let mut hls_list: Vec<&AudioFormatInfo> = formats
        .iter()
        .filter(|f| f.protocol == "m3u8_native")
        .collect();
    hls_list.sort_by(by_best_quality);

    let is_opus = |f: &&AudioFormatInfo| f.ext == "webm" || f.acodec.contains("opus");
    let is_aac = |f: &&AudioFormatInfo| f.ext == "m4a" || f.acodec.contains("mp4a") || f.acodec.contains("aac");

    let mut opus: Vec<&AudioFormatInfo> = direct_list.iter().copied().filter(is_opus).collect();
    let mut aac: Vec<&AudioFormatInfo> = direct_list.iter().copied().filter(is_aac).collect();

    opus.sort_by(by_best_quality);
    aac.sort_by(by_best_quality);
    direct_list.sort_by(by_best_quality);

    // Unless user requested Turbo/data-saver mode, genuine lossless or >=300kbps streams
    // (e.g. Archive FLAC, Audius WAV/320kbps) beat standard compressed streams regardless of codec tag.
    let top_is_hi_res = !prefer_fast_bitrate
        && direct_list.first().is_some_and(|f| {
            matches!(f.ext.as_str(), "flac" | "wav" | "aiff" | "alac")
                || f.acodec.contains("flac")
                || f.abr >= 300.0
        });

    let direct = if top_is_hi_res {
        direct_list.first().copied().cloned()
    } else if preferred_codec == "aac" {
        aac.first()
            .or_else(|| opus.first())
            .or_else(|| direct_list.first())
            .copied()
            .cloned()
    } else {
        opus.first()
            .or_else(|| aac.first())
            .or_else(|| direct_list.first())
            .copied()
            .cloned()
    };

    (direct, hls_list.first().copied().cloned())
}

#[cfg(test)]
fn pick_audio_formats(
    formats: &[AudioFormatInfo],
    preferred_codec: &str,
) -> (Option<AudioFormatInfo>, Option<AudioFormatInfo>) {
    pick_audio_formats_for_mode(formats, preferred_codec, "aac")
}

fn get_mime_type(ext: &str, acodec: &str) -> String {
    if ext == "webm" || acodec.contains("opus") {
        "audio/webm".to_string()
    } else if ext == "m4a" || acodec.contains("mp4a") || acodec.contains("aac") {
        "audio/mp4".to_string()
    } else if ext == "flac" || acodec.contains("flac") {
        "audio/flac".to_string()
    } else if ext == "wav" || acodec.contains("pcm") {
        "audio/wav".to_string()
    } else if ext == "mp3" || acodec.contains("mp3") {
        "audio/mpeg".to_string()
    } else if ext == "ogg" || acodec.contains("vorbis") {
        "audio/ogg".to_string()
    } else {
        "application/octet-stream".to_string()
    }
}

fn is_external_source(client_used: &str) -> bool {
    matches!(client_used, "audius" | "archive" | "soundcloud" | "bandcamp")
}

fn build_cache_filename(
    video_id: &str,
    resolved_id: &str,
    client_used: &str,
    format_id: &str,
    ext: &str,
) -> String {
    if is_external_source(client_used) {
        format!(
            "{}_ext_{}_{}.{}",
            sanitize_token(video_id, "track"),
            sanitize_token(client_used, "ext"),
            sanitize_token(format_id, "audio"),
            sanitize_token(ext, "mp3")
        )
    } else {
        get_stream_cache_filename(resolved_id, format_id, ext)
    }
}

fn cached_needs_pcm(mime_type: &str) -> bool {
    mime_type.contains("webm")
        || mime_type.contains("flac")
        || mime_type.contains("wav")
        || mime_type.contains("ogg")
}

fn is_pipe_decodable_ext(ext: &str) -> bool {
    matches!(ext, "webm" | "mp3" | "flac" | "wav" | "ogg")
}

fn ffmpeg_input_format_for_ext(ext: &str) -> &'static str {
    match ext {
        "webm" => "webm",
        "mp3" => "mp3",
        "flac" => "flac",
        "wav" => "wav",
        "ogg" => "ogg",
        _ => "webm",
    }
}

async fn fetch_hls_segments_list(
    http: &Client,
    hls: &HlsInfo,
    cancel: Option<&mut CancelSignal>,
    cancel_err: &str,
) -> Result<(Vec<String>, bool), String> {
    if !hls.seg_urls.is_empty() {
        let mut urls = Vec::with_capacity(hls.seg_urls.len() + usize::from(hls.init_url.is_some()));
        if let Some(ref init_u) = hls.init_url {
            urls.push(init_u.clone());
        }
        urls.extend(hls.seg_urls.iter().cloned());
        return Ok((urls, hls.is_fmp4));
    }

    let mut req = http.get(&hls.url).timeout(Duration::from_secs(10));
    for (k, v) in &hls.headers {
        req = req.header(k, v);
    }
    let m3u8_res = if let Some(sig) = cancel {
        tokio::select! {
            biased;
            _ = sig.cancelled() => return Err(cancel_err.to_string()),
            res = req.send() => res.map_err(|e| format!("HLS playlist: {e}"))?,
        }
    } else {
        req.send().await.map_err(|e| format!("HLS playlist: {e}"))?
    };
    if !m3u8_res.status().is_success() {
        return Err(format!("HLS playlist HTTP {}", m3u8_res.status()));
    }
    let m3u8_text = m3u8_res
        .text()
        .await
        .map_err(|e| format!("HLS playlist body: {e}"))?;
    let parsed = parse_hls_playlist_text(&hls.url, &m3u8_text);
    let mut urls =
        Vec::with_capacity(parsed.segment_urls.len() + usize::from(parsed.init_url.is_some()));
    if let Some(init_u) = parsed.init_url {
        urls.push(init_u);
    }
    urls.extend(parsed.segment_urls);
    Ok((urls, parsed.is_fmp4))
}

pub fn sanitize_token(val: &str, fallback: &str) -> String {
    let cleaned: String = val
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn get_stream_cache_filename(resolved_id: &str, format_id: &str, ext: &str) -> String {
    format!(
        "{}_{}.{}",
        sanitize_token(resolved_id, "track"),
        sanitize_token(format_id, "audio"),
        sanitize_token(ext, "webm")
    )
}

fn is_fragmented_mp4(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut buf = [0u8; 2048];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    buf[..n].windows(4).any(|w| w == b"mvex")
}

fn extract_clen_from_url(raw_url: &str) -> u64 {
    let Ok(parsed) = Url::parse(raw_url) else {
        return 0;
    };
    parsed
        .query_pairs()
        .find(|(k, _)| k == "clen")
        .and_then(|(_, v)| v.parse::<u64>().ok())
        .unwrap_or(0)
}

fn compute_expiry_duration(raw_url: &str) -> Duration {
    if let Ok(parsed) = Url::parse(raw_url) {
        if let Some(exp_sec) = parsed
            .query_pairs()
            .find(|(k, _)| k == "expire")
            .and_then(|(_, v)| v.parse::<u64>().ok())
        {
            let exp_ms = exp_sec.saturating_mul(1000);
            let now = now_ms();
            let buffer = 5 * 60 * 1000;
            if exp_ms > now + buffer + 10_000 {
                let ttl_ms = (exp_ms - now - buffer).min(DEFAULT_STREAM_TTL.as_millis() as u64);
                return Duration::from_millis(ttl_ms);
            }
        }
    }
    DEFAULT_STREAM_TTL
}

enum ByteRange {
    Ok {
        is_range: bool,
        start: u64,
        end: u64,
    },
    Invalid,
}

fn parse_byte_range(range_hdr: Option<&str>, total_size: u64) -> ByteRange {
    let Some(raw) = range_hdr else {
        return if total_size == 0 {
            ByteRange::Invalid
        } else {
            ByteRange::Ok {
                is_range: false,
                start: 0,
                end: total_size - 1,
            }
        };
    };

    static RANGE_RE: once_cell::sync::Lazy<Regex> =
        once_cell::sync::Lazy::new(|| Regex::new(r"bytes=(\d*)-(\d*)").unwrap());
    let Some(caps) = RANGE_RE.captures(raw) else {
        return ByteRange::Invalid;
    };

    if total_size == 0 {
        return ByteRange::Invalid;
    }

    let s_str = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let e_str = caps.get(2).map(|m| m.as_str()).unwrap_or("");

    let (start, mut end) = if s_str.is_empty() && !e_str.is_empty() {
        let Ok(suffix) = e_str.parse::<u64>() else {
            return ByteRange::Invalid;
        };
        if suffix == 0 {
            return ByteRange::Invalid;
        }
        (total_size.saturating_sub(suffix), total_size - 1)
    } else if !s_str.is_empty() {
        let Ok(s) = s_str.parse::<u64>() else {
            return ByteRange::Invalid;
        };
        let e = if e_str.is_empty() {
            total_size - 1
        } else {
            let Ok(parsed_e) = e_str.parse::<u64>() else {
                return ByteRange::Invalid;
            };
            parsed_e
        };
        (s, e)
    } else {
        return ByteRange::Invalid;
    };

    if start > end || start >= total_size {
        return ByteRange::Invalid;
    }
    end = end.min(total_size - 1);
    ByteRange::Ok {
        is_range: true,
        start,
        end,
    }
}

async fn wait_until_ms(target_ms: u64) {
    let now = now_ms();
    if target_ms > now {
        tokio::time::sleep(Duration::from_millis(target_ms - now)).await;
    }
}

async fn wait_until_ms_cancellable(
    target_ms: u64,
    cancel: Option<&mut CancelSignal>,
) -> Result<(), String> {
    if cancel.as_deref().is_some_and(CancelSignal::is_cancelled) {
        return Err("Download superseded".to_string());
    }
    let now = now_ms();
    if target_ms <= now {
        return Ok(());
    }
    let dur = Duration::from_millis(target_ms - now);
    if let Some(sig) = cancel {
        tokio::select! {
            biased;
            _ = sig.cancelled() => Err("Download superseded".to_string()),
            _ = tokio::time::sleep(dur) => Ok(()),
        }
    } else {
        tokio::time::sleep(dur).await;
        Ok(())
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn set_header(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(val) = HeaderValue::from_str(value) {
        headers.insert(name, val);
    }
}

fn set_custom_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(val) = HeaderValue::from_str(value) {
        headers.insert(header::HeaderName::from_static(name), val);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_video_ids_and_detects_codec() {
        assert!(is_valid_video_id("UoXllQoqEBY"));
        assert!(!is_valid_video_id("../etc/passwd"));
        assert!(!is_valid_video_id("ab"));

        let safari_ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";
        let chrome_ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
        assert_eq!(detect_preferred_codec("auto", safari_ua), "aac");
        assert_eq!(detect_preferred_codec("auto", chrome_ua), "opus");
        assert_eq!(detect_preferred_codec("turbo", safari_ua), "aac");
        assert_eq!(detect_preferred_codec("turbo", chrome_ua), "opus");
        assert_eq!(detect_preferred_codec("opus", safari_ua), "opus");
        assert_eq!(detect_preferred_codec("aac", chrome_ua), "aac");
    }

    #[test]
    fn picks_highest_bitrate_and_prefers_non_drc() {
        let mk = |id: &str, ext: &str, acodec: &str, abr: f64, is_drc: bool| AudioFormatInfo {
            format_id: id.to_string(),
            ext: ext.to_string(),
            acodec: acodec.to_string(),
            abr,
            asr: 48000,
            filesize: 1000,
            filesize_approx: 0,
            protocol: "https".to_string(),
            url: "https://example.com".to_string(),
            available_at: 0,
            http_headers: HashMap::new(),
            is_drc,
            hls_segments: Vec::new(),
            hls_init_url: None,
            hls_is_fmp4: false,
        };
        let formats = vec![
            mk("140-drc", "m4a", "mp4a.40.2", 131.0, true),
            mk("140", "m4a", "mp4a.40.2", 130.0, false),
            mk("141", "m4a", "mp4a.40.2", 256.0, false),
            mk("251", "webm", "opus", 160.0, false),
        ];
        let (aac_best, _) = pick_audio_formats(&formats, "aac");
        assert_eq!(aac_best.unwrap().format_id, "141");

        let (turbo_fast, _) = pick_audio_formats_for_mode(&formats, "aac", "turbo");
        assert_eq!(turbo_fast.unwrap().format_id, "140");

        let no_premium = vec![
            mk("140-drc", "m4a", "mp4a.40.2", 131.0, true),
            mk("140", "m4a", "mp4a.40.2", 130.0, false),
        ];
        let (non_drc, _) = pick_audio_formats(&no_premium, "aac");
        assert_eq!(non_drc.unwrap().format_id, "140");
    }

    #[test]
    fn parses_byte_ranges_accurately() {
        match parse_byte_range(None, 1000) {
            ByteRange::Ok {
                is_range,
                start,
                end,
            } => {
                assert!(!is_range);
                assert_eq!(start, 0);
                assert_eq!(end, 999);
            }
            ByteRange::Invalid => panic!("expected full range"),
        }

        match parse_byte_range(Some("bytes=100-199"), 1000) {
            ByteRange::Ok {
                is_range,
                start,
                end,
            } => {
                assert!(is_range);
                assert_eq!(start, 100);
                assert_eq!(end, 199);
            }
            ByteRange::Invalid => panic!("expected valid range"),
        }

        match parse_byte_range(Some("bytes=-200"), 1000) {
            ByteRange::Ok {
                is_range,
                start,
                end,
            } => {
                assert!(is_range);
                assert_eq!(start, 800);
                assert_eq!(end, 999);
            }
            ByteRange::Invalid => panic!("expected valid suffix range"),
        }

        assert!(matches!(
            parse_byte_range(Some("bytes=1200-"), 1000),
            ByteRange::Invalid
        ));
    }

    #[test]
    fn parses_content_range_and_mp4_sidx_boxes() {
        assert_eq!(parse_content_range_bounds("bytes 0-1023/5000"), Some((0, 1023)));
        assert_eq!(parse_content_range_bounds("bytes 512-1023/*"), Some((512, 1023)));
        assert_eq!(parse_content_range_bounds("invalid"), None);

        let mk_box = |tag: &[u8; 4], payload: &[u8]| -> Vec<u8> {
            let size = (8 + payload.len()) as u32;
            let mut out = Vec::with_capacity(size as usize);
            out.extend_from_slice(&size.to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out
        };

        let ftyp = mk_box(b"ftyp", b"dash\0\0\0\0iso6mp41");
        let mvex = mk_box(b"mvex", &[0u8; 8]);
        let moov = mk_box(b"moov", &mvex);

        let mut sidx_body = Vec::new();
        sidx_body.extend_from_slice(&[0u8, 0, 0, 0]); // version=0, flags=0
        sidx_body.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        sidx_body.extend_from_slice(&44100u32.to_be_bytes()); // timescale
        sidx_body.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
        sidx_body.extend_from_slice(&0u32.to_be_bytes()); // first_offset
        sidx_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
        sidx_body.extend_from_slice(&2u16.to_be_bytes()); // reference_count = 2
        // entry 0: size=1000, dur=220500 (5.0s)
        sidx_body.extend_from_slice(&1000u32.to_be_bytes());
        sidx_body.extend_from_slice(&220500u32.to_be_bytes());
        sidx_body.extend_from_slice(&0u32.to_be_bytes());
        // entry 1: size=1500, dur=220500 (5.0s)
        sidx_body.extend_from_slice(&1500u32.to_be_bytes());
        sidx_body.extend_from_slice(&220500u32.to_be_bytes());
        sidx_body.extend_from_slice(&0u32.to_be_bytes());
        let sidx = mk_box(b"sidx", &sidx_body);

        let mut sample = Vec::new();
        sample.extend_from_slice(&ftyp);
        sample.extend_from_slice(&moov);
        sample.extend_from_slice(&sidx);
        let sidx_end = sample.len() as u64;
        sample.extend_from_slice(&mk_box(b"moof", &[0u8; 16]));

        let parsed = parse_mp4_init_and_sidx(&sample);
        assert!(parsed.is_fmp4);
        assert!(parsed.has_sidx);
        assert_eq!(parsed.init_bytes.len(), ftyp.len() + moov.len());
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].byte_offset, sidx_end);
        assert!((parsed.segments[0].start_secs - 0.0).abs() < 0.001);
        assert_eq!(parsed.segments[1].byte_offset, sidx_end + 1000);
        assert!((parsed.segments[1].start_secs - 5.0).abs() < 0.001);
        assert!((parsed.duration_secs - 10.0).abs() < 0.001);

        assert_eq!(lookup_sidx_seek(&parsed.segments, 0).unwrap().0, sidx_end);
        assert_eq!(lookup_sidx_seek(&parsed.segments, 6).unwrap().0, sidx_end + 1000);

        // Non-fragmented MP4 (no mvex inside moov)
        let plain_moov = mk_box(b"moov", &mk_box(b"mvhd", &[0u8; 16]));
        let mut plain_mp4 = Vec::new();
        plain_mp4.extend_from_slice(&ftyp);
        plain_mp4.extend_from_slice(&plain_moov);
        let parsed_plain = parse_mp4_init_and_sidx(&plain_mp4);
        assert!(!parsed_plain.is_fmp4);
        assert!(!parsed_plain.has_sidx);
    }

    #[test]
    fn fast_hls_always_enabled_when_hls_is_primary_even_for_long_videos() {
        let hls = HlsInfo {
            format_id: "234".to_string(),
            url: "https://example.com/playlist.m3u8".to_string(),
            headers: HashMap::new(),
            abr: 132,
            available_at_ms: 0,
            cache_filename: "test_234.m4a".to_string(),
            seg_urls: vec![],
            init_url: None,
            is_fmp4: false,
        };
        let resolved_hls_only = ResolvedAudio {
            original_id: "abc123def".to_string(),
            resolved_id: "abc123def".to_string(),
            used_fallback: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            duration: 3600,
            thumbnail: String::new(),
            format_id: "234".to_string(),
            ext: "m4a".to_string(),
            acodec: "aac".to_string(),
            abr: 132,
            asr: 44100,
            mime_type: "audio/mp4".to_string(),
            total_size: 0,
            url: "https://example.com/playlist.m3u8".to_string(),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: 0,
            cache_filename: "abc123def_234.m4a".to_string(),
            hls: Some(hls),
            client_used: "ios".to_string(),
        };
        assert!(should_use_fast_hls(&resolved_hls_only, "aac", "aac", true));
        assert!(!should_use_fast_hls(&resolved_hls_only, "aac", "aac", false));
    }

    #[test]
    fn prioritizes_lossless_and_high_res_when_not_turbo_and_builds_external_cache_names() {
        let mk = |id: &str, ext: &str, acodec: &str, abr: f64| AudioFormatInfo {
            format_id: id.to_string(),
            ext: ext.to_string(),
            acodec: acodec.to_string(),
            abr,
            asr: 48000,
            filesize: 1000,
            filesize_approx: 0,
            protocol: "https".to_string(),
            url: "https://example.com".to_string(),
            available_at: 0,
            http_headers: HashMap::new(),
            is_drc: false,
            hls_segments: Vec::new(),
            hls_init_url: None,
            hls_is_fmp4: false,
        };
        let formats = vec![
            mk("140", "m4a", "mp4a.40.2", 130.0),
            mk("mp3_320", "mp3", "mp3", 320.0),
            mk("flac", "flac", "flac", 950.0),
        ];
        let (std_pick, _) = pick_audio_formats_for_mode(&formats, "aac", "aac");
        assert_eq!(std_pick.unwrap().format_id, "flac");

        let (turbo_pick, _) = pick_audio_formats_for_mode(&formats, "aac", "turbo");
        assert_eq!(turbo_pick.unwrap().format_id, "140");

        assert_eq!(get_mime_type("flac", "flac"), "audio/flac");
        assert_eq!(get_mime_type("mp3", "mp3"), "audio/mpeg");
        assert_eq!(get_mime_type("wav", "pcm_s16le"), "audio/wav");

        assert_eq!(
            build_cache_filename("vid123", "aud_99", "audius", "mp3_320", "mp3"),
            "vid123_ext_audius_mp3_320.mp3"
        );
        assert_eq!(
            build_cache_filename("vid123", "altVid456", "innertube_alt", "141", "m4a"),
            "altVid456_141.m4a"
        );
    }
}
