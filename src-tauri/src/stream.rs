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
use bytes::{Bytes, BytesMut};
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
    pub seg_durations: Vec<f64>,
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
    byte_size: u64,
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

#[derive(Debug, Clone)]
struct WebmCuePoint {
    byte_offset: u64,
    start_secs: f64,
}

#[derive(Debug, Clone)]
struct WebmInitIndex {
    init_bytes: Bytes,
    duration_secs: f64,
    is_webm: bool,
    has_cues: bool,
    cues_file_offset: Option<u64>,
    cues_end_offset: u64,
    seg_payload_offset: u64,
    timecode_scale_ns: u64,
    cues: Vec<WebmCuePoint>,
}

struct LiveCancelGuard {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
    notifies: Vec<Arc<tokio::sync::Notify>>,
}

struct ForegroundFetchGuard<'a> {
    pipeline: &'a StreamPipeline,
}

impl Drop for ForegroundFetchGuard<'_> {
    fn drop(&mut self) {
        self.pipeline
            .active_foreground_fetches
            .fetch_sub(1, Ordering::AcqRel);
    }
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

enum CompressedStreamEvent {
    Chunk(Bytes),
    SwitchSource(ResolvedAudio),
    Error(std::io::Error),
}

#[derive(Clone)]
enum LiveChunkSink {
    Pcm(tokio::sync::mpsc::Sender<CompressedStreamEvent>),
    Mse(tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>),
}

impl LiveChunkSink {
    async fn send_chunk(&self, bytes: Bytes) -> bool {
        match self {
            Self::Pcm(tx) => tx.send(CompressedStreamEvent::Chunk(bytes)).await.is_ok(),
            Self::Mse(tx) => tx.send(Ok(bytes)).await.is_ok(),
        }
    }

    async fn send_switch(&self, refreshed: ResolvedAudio) {
        match self {
            Self::Pcm(tx) => {
                let _ = tx.send(CompressedStreamEvent::SwitchSource(refreshed)).await;
            }
            Self::Mse(tx) => {
                let _ = tx
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "Mid-stream source switched",
                    )))
                    .await;
            }
        }
    }

    async fn send_error(&self, err: std::io::Error) {
        match self {
            Self::Pcm(tx) => {
                let _ = tx.send(CompressedStreamEvent::Error(err)).await;
            }
            Self::Mse(tx) => {
                let _ = tx.send(Err(err)).await;
            }
        }
    }
}

struct LiveTeeGuard {
    set: Arc<StdMutex<HashSet<PathBuf>>>,
    key: PathBuf,
}

impl Drop for LiveTeeGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

#[derive(Clone, Copy)]
struct StreamPacer {
    start: tokio::time::Instant,
    emitted: u64,
    burst_bytes: u64,
    bytes_per_sec: f64,
}

impl StreamPacer {
    fn pcm(sample_rate: u32) -> Self {
        let realtime_bps = (sample_rate as f64) * 8.0;
        Self {
            start: tokio::time::Instant::now(),
            emitted: 0,
            // ~3s burst (~1.15 MB @ 48kHz) keeps startup instant without pegging ffmpeg/AudioWorklet CPU
            burst_bytes: (sample_rate as u64) * 8 * 3,
            bytes_per_sec: realtime_bps * 1.15,
        }
    }

    fn long_mse() -> Self {
        Self {
            start: tokio::time::Instant::now(),
            emitted: 0,
            // ~1.5 MB burst fills MSE's 60s window fast, then ~96 KB/s paces multi-hour tracks.
            burst_bytes: 1536 * 1024,
            bytes_per_sec: 96.0 * 1024.0,
        }
    }

    fn delay_for_len(&mut self, bytes_len: usize) -> Option<tokio::time::Instant> {
        self.emitted = self.emitted.saturating_add(bytes_len as u64);
        if self.emitted <= self.burst_bytes || self.bytes_per_sec <= 0.0 {
            return None;
        }
        let extra = (self.emitted - self.burst_bytes) as f64;
        let target = self.start + Duration::from_secs_f64(extra / self.bytes_per_sec);
        let now = tokio::time::Instant::now();
        (target > now).then_some(target)
    }

    async fn pace(&mut self, bytes_len: usize) {
        if let Some(target) = self.delay_for_len(bytes_len) {
            tokio::time::sleep_until(target).await;
        }
    }
}

#[derive(Clone)]
enum ChunkFail {
    Eof,
    Forbidden,
    Err(String),
}

struct TempPartCleanupGuard {
    path: Option<PathBuf>,
}

impl TempPartCleanupGuard {
    fn disarm(&mut self) -> Option<PathBuf> {
        self.path.take()
    }
}

impl Drop for TempPartCleanupGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = tokio::fs::remove_file(p).await;
                });
            } else {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

fn record_earliest_chunk_fail(
    slot: &StdMutex<Option<(usize, ChunkFail)>>,
    idx: usize,
    fail: ChunkFail,
) {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let replace = match *guard {
        Some((existing_idx, _)) => idx < existing_idx,
        None => true,
    };
    if replace {
        *guard = Some((idx, fail));
    }
}

fn is_same_byte_stream(old: &ResolvedAudio, new: &ResolvedAudio) -> bool {
    new.resolved_id == old.resolved_id
        && new.format_id == old.format_id
        && new.ext == old.ext
        && !new.url.contains(".m3u8")
        && (old.total_size == 0 || new.total_size == 0 || new.total_size == old.total_size)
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

#[derive(Debug)]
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
    webm_init_cache: TTLCache<WebmInitIndex>,
    last_touch_at: StdMutex<HashMap<PathBuf, u64>>,
    inflight_resolves: StdMutex<HashMap<String, InflightResolveEntry>>,
    active_downloads: StdMutex<HashMap<PathBuf, ActiveDownloadEntry>>,
    active_live_tees: Arc<StdMutex<HashSet<PathBuf>>>,
    prefetch_queue: StdMutex<VecDeque<PrefetchItem>>,
    prefetch_seen: StdMutex<HashSet<String>>,
    active_prefetches: AtomicUsize,
    active_foreground_fetches: AtomicUsize,
    foreground_cooldown_until_ms: AtomicU64,
    temp_seq: AtomicU64,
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
            .pool_max_idle_per_host(8)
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
            webm_init_cache: TTLCache::new(12, Duration::from_secs(30 * 60)),
            last_touch_at: StdMutex::new(HashMap::new()),
            inflight_resolves: StdMutex::new(HashMap::new()),
            active_downloads: StdMutex::new(HashMap::new()),
            active_live_tees: Arc::new(StdMutex::new(HashSet::new())),
            prefetch_queue: StdMutex::new(VecDeque::new()),
            prefetch_seen: StdMutex::new(HashSet::new()),
            active_prefetches: AtomicUsize::new(0),
            active_foreground_fetches: AtomicUsize::new(0),
            foreground_cooldown_until_ms: AtomicU64::new(0),
            temp_seq: AtomicU64::new(1),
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

    pub fn fallback_id_for(&self, video_id: &str) -> Option<String> {
        self.fallback_id_map.get(video_id)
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
            self.foreground_cooldown_until_ms
                .store(now_ms() + 1800, Ordering::Release);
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

    fn begin_foreground_fetch(&self) -> ForegroundFetchGuard<'_> {
        self.active_foreground_fetches
            .fetch_add(1, Ordering::AcqRel);
        ForegroundFetchGuard { pipeline: self }
    }

    fn evict_track_resolution_caches(
        &self,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        resolved_opt: Option<&ResolvedAudio>,
    ) {
        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        let res_key = format!("{video_id}:{preferred_codec}:{mode_bucket}");
        self.resolved_cache.delete(&res_key);
        if let Some(r) = resolved_opt {
            let init_key = format!("{}:{}", r.resolved_id, r.format_id);
            self.mp4_init_cache.delete(&init_key);
            self.webm_init_cache.delete(&init_key);
            if r.used_fallback {
                self.fallback_id_map.delete(video_id);
            }
        }
    }

    fn purge_cached_file(&self, path: &Path) {
        let _ = std::fs::remove_file(path);
        self.verified_cache_meta.delete(&path.to_string_lossy());
    }

    fn purge_disk_cache_for_video(&self, video_id: &str, preferred_codec: &str, format_pref: &str) {
        let mut removed_paths = HashSet::new();
        for _ in 0..6 {
            let Some(hit) =
                self.find_disk_cached_by_video_id(video_id, preferred_codec, format_pref)
            else {
                break;
            };
            if !removed_paths.insert(hit.file_path.clone()) {
                break;
            }
            self.purge_cached_file(&hit.file_path);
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

        // Fast Pure-Rust YouTube recovery (~200-350ms) on mid-stream/seek 403 (~900KB PO-Token gate)
        // before spending seconds searching external sources or invoking yt-dlp.
        if !penalize_client
            && current.original_id == current.resolved_id
            && !failed_clients
                .iter()
                .any(|c| c == "visionos" || c == "visionos_hls")
        {
            if let Some(vis_data) = self
                .innertube
                .try_visionos_recovery(&current.original_id, preferred_codec)
                .await
            {
                if let Ok(resolved_vis) = self.build_resolved_audio_from_media(
                    &current.original_id,
                    vis_data,
                    current.original_id.clone(),
                    current.used_fallback,
                    preferred_codec,
                    format_pref,
                ) {
                    let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
                    let cache_key = format!("{}:{preferred_codec}:{mode_bucket}", current.original_id);
                    let ttl = Duration::from_millis(resolved_vis.expires_at_ms.saturating_sub(now_ms()));
                    if !ttl.is_zero() {
                        self.resolved_cache
                            .set_with_ttl(cache_key, resolved_vis.clone(), ttl);
                    }
                    return Ok(resolved_vis);
                }
            }
            failed_clients.push("visionos".to_string());
        }

        if !penalize_client
            && preferred_codec == "aac"
            && current.original_id == current.resolved_id
            && !failed_clients.iter().any(|c| c == "ios_hls")
        {
            if let Some(hls_data) = self.innertube.try_ios_hls_only(&current.original_id).await {
                if let Ok(resolved_hls) = self.build_resolved_audio_from_media(
                    &current.original_id,
                    hls_data,
                    current.original_id.clone(),
                    current.used_fallback,
                    preferred_codec,
                    format_pref,
                ) {
                    let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
                    let cache_key = format!("{}:{preferred_codec}:{mode_bucket}", current.original_id);
                    let ttl = Duration::from_millis(resolved_hls.expires_at_ms.saturating_sub(now_ms()));
                    if !ttl.is_zero() {
                        self.resolved_cache
                            .set_with_ttl(cache_key, resolved_hls.clone(), ttl);
                    }
                    return Ok(resolved_hls);
                }
            }
            failed_clients.push("ios_hls".to_string());
        }

        // Mid-stream 403 (~900KB PO-Token gate) affects both ios and android adaptive URLs:
        // allow fast Innertube only if `visionos` has not already failed; otherwise go straight to external / yt-dlp.
        let visionos_failed = failed_clients
            .iter()
            .any(|c| c == "visionos" || c == "visionos_hls");
        let bypass_fast = visionos_failed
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

    fn build_resolved_audio_from_media(
        &self,
        video_id: &str,
        data: ExtractedMedia,
        resolved_id: String,
        used_fallback: bool,
        preferred_codec: &str,
        format_pref: &str,
    ) -> Result<ResolvedAudio, StreamError> {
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

        Ok(ResolvedAudio {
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
                seg_durations: h.hls_seg_durations,
                init_url: h.hls_init_url,
                is_fmp4: h.hls_is_fmp4,
            }),
            client_used,
        })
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
        let resolved = self.build_resolved_audio_from_media(
            video_id,
            data,
            resolved_id,
            used_fallback,
            preferred_codec,
            format_pref,
        )?;
        let ttl = Duration::from_millis(resolved.expires_at_ms.saturating_sub(now_ms()));
        if !ttl.is_zero() {
            self.resolved_cache
                .set_with_ttl(cache_key.to_string(), resolved.clone(), ttl);
        }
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
            // Only persist fallback mappings on initial resolution; mid-stream/seek 403 recovery
            // must never hijack the original track's cache identity for 12 hours.
            if !bypass_fast_extract
                && ext_data.client_used == "innertube_alt"
                && ext_resolved_id != video_id
            {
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
                    let fast_data = self
                        .innertube
                        .try_fast_innertube_extract(&candidate.id, preferred_codec)
                        .await;
                    let extracted = match fast_data {
                        Some(d) => Ok(d),
                        None => self.ytdlp.extract(&candidate.id).await,
                    };
                    if let Ok(data) = extracted {
                        if !bypass_fast_extract {
                            self.fallback_id_map
                                .set(video_id.to_string(), candidate.id.clone());
                        }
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
        pcm_ok: bool,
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
        let _fg_fetch_guard = (*method == Method::GET).then(|| self.begin_foreground_fetch());

        // 1. Instant disk cache hit before invoking extractor (or purge stale cache on reload)
        if force_reload {
            self.purge_disk_cache_for_video(video_id, preferred_codec, format_pref);
            self.evict_track_resolution_caches(video_id, preferred_codec, format_pref, None);
            self.fallback_id_map.delete(video_id);
        } else {
            if let Some(hit) = self.find_disk_cached_by_video_id(video_id, preferred_codec, format_pref)
            {
                if (pcm_mode || pcm_ok)
                    && *method == Method::GET
                    && cached_needs_pcm(&hit.mime_type)
                {
                    if let Some(ref ff) = self.sidecars.binaries.read().await.ffmpeg_path.clone() {
                        match self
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
                            Ok(resp) => return Ok(resp),
                            Err(e) if e == "Download superseded" => {
                                return Err(StreamError::internal(e));
                            }
                            Err(_) => {
                                self.purge_cached_file(&hit.file_path);
                            }
                        }
                    }
                }
                if hit.file_path.exists() {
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
        }

        // 2. Resolve audio metadata & stream URLs (fast Innertube -> fast external -> yt-dlp)
        let resolved = self
            .resolve_audio(video_id, preferred_codec, format_pref, hint, force_reload)
            .await?;

        if !force_reload {
            if let Some(hit) = self.find_existing_cached_file(&resolved, format_pref) {
                if (pcm_mode || pcm_ok)
                    && *method == Method::GET
                    && cached_needs_pcm(&hit.mime_type)
                {
                    if let Some(ref ff) = self.sidecars.binaries.read().await.ffmpeg_path.clone() {
                        match self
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
                            Ok(resp) => return Ok(resp),
                            Err(e) if e == "Download superseded" => {
                                return Err(StreamError::internal(e));
                            }
                            Err(_) => {
                                self.purge_cached_file(&hit.file_path);
                            }
                        }
                    }
                }
                if hit.file_path.exists() {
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
                return match self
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
                    .await
                {
                    Ok(resp) => Ok(resp),
                    Err(e) => {
                        if e.message != "Download superseded" {
                            self.evict_track_resolution_caches(
                                video_id,
                                preferred_codec,
                                format_pref,
                                Some(&resolved),
                            );
                        }
                        Err(e)
                    }
                };
            }

            if !use_fast_hls && is_pipe_decodable_ext(&resolved.ext) {
                let upgrade_sample_rate = match live_mode {
                    LiveStreamMode::Pcm { sample_rate } => Some(sample_rate),
                    // Upgrade unplayable WebM/Ogg fallback tracks on AppleWebKit when pcm_ok=1
                    _ if pcm_ok && matches!(resolved.ext.as_str(), "webm" | "ogg") => {
                        Some(target_pcm_sr)
                    }
                    _ => None,
                };
                if let Some(sample_rate) = upgrade_sample_rate {
                    if let Some(ref ff) = ffmpeg_path {
                        match self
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
                            Ok(resp) => return Ok(resp),
                            Err(e) if e == "Download superseded" => {
                                return Err(StreamError::internal(e));
                            }
                            Err(_) => {
                                self.evict_track_resolution_caches(
                                    video_id,
                                    preferred_codec,
                                    format_pref,
                                    Some(&resolved),
                                );
                            }
                        }
                    }
                }
            }

            // Use live segment streaming when seeking, for long tracks (>25min), or in live MSE/PCM
            // mode when HLS is primary so seeking stays instant without waiting for full-track remux.
            let prefer_live_hls = seek_seconds > 0
                || resolved.duration > 1500
                || (live_mode != LiveStreamMode::None
                    && (resolved.url.contains(".m3u8") || resolved.total_size == 0));
            if use_fast_hls && prefer_live_hls && live_mode != LiveStreamMode::None {
                if let Some(ref ff) = ffmpeg_path {
                    match self
                        .stream_hls_live(&resolved, ff, video_id, seek_seconds, fg_epoch, live_mode)
                        .await
                    {
                        Ok(resp) => return Ok(resp),
                        Err(e) if e == "Download superseded" => {
                            return Err(StreamError::internal(e));
                        }
                        Err(_) => {
                            self.evict_track_resolution_caches(
                                video_id,
                                preferred_codec,
                                format_pref,
                                Some(&resolved),
                            );
                        }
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

        match self
            .serve_direct_upstream_range(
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
        {
            Ok(resp) => Ok(resp),
            Err(e) => {
                if e.message != "Download superseded" {
                    self.evict_track_resolution_caches(
                        video_id,
                        preferred_codec,
                        format_pref,
                        Some(&resolved),
                    );
                }
                Err(e)
            }
        }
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

        // If this initial head probe fails (not when superseded by a newer track click), evict
        // the half-used URL from resolved_cache so re-clicking gets a fresh URL instead of
        // remaining poisoned. Never evict on normal track-switch cancellation.
        struct AbortedHeadGuard<'a> {
            pipeline: &'a StreamPipeline,
            cache_key: String,
            init_key: String,
            cancel: CancelSignal,
            completed: bool,
        }
        impl Drop for AbortedHeadGuard<'_> {
            fn drop(&mut self) {
                if !self.completed && !self.cancel.is_cancelled() {
                    self.pipeline.resolved_cache.delete(&self.cache_key);
                    self.pipeline.mp4_init_cache.delete(&self.init_key);
                }
            }
        }
        let mode_bucket = if format_pref == "turbo" { "turbo" } else { "std" };
        let res_cache_key = format!("{video_id}:{preferred_codec}:{mode_bucket}");
        let mut head_guard = AbortedHeadGuard {
            pipeline: self,
            cache_key: res_cache_key,
            init_key: init_cache_key.clone(),
            cancel: init_cancel.clone(),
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
            if active.ext != "m4a" || active.url.contains(".m3u8") {
                head_guard.completed = true;
                if active.hls.is_some() && active.url.contains(".m3u8") {
                    if let Some(ff) = ffmpeg_path {
                        if live_mode != LiveStreamMode::None {
                            if let Ok(resp) = self
                                .stream_hls_live(&active, ff, video_id, seek_seconds, fg_epoch, live_mode)
                                .await
                            {
                                return Ok(resp);
                            }
                        }
                    }
                }
                if is_pipe_decodable_ext(&active.ext) {
                    if let (LiveStreamMode::Pcm { sample_rate }, Some(ff)) = (live_mode, ffmpeg_path)
                    {
                        if let Ok(resp) = self
                            .stream_upstream_audio_pcm(
                                &active,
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
                return Ok(mode_hint_response("native-stream"));
            }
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
                let post_head_key = format!("{}:{}", active.resolved_id, active.format_id);
                self.mp4_init_cache.set(post_head_key, parsed.clone());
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
            && mp4_index.sidx_end_offset <= 4 * 1024 * 1024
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
                let post_sidx_key = format!("{}:{}", active.resolved_id, active.format_id);
                self.mp4_init_cache.set(post_sidx_key, parsed.clone());
                mp4_index = parsed;
            }
        }

        let mut seek_applied = false;
        let mut seek_start_secs = 0.0f64;
        let mut first_payload: Option<Bytes> = None;
        let mut next_offset: u64 = 0;
        let mut switched_on_seek: Option<ResolvedAudio> = None;

        if seek_seconds > 0 {
            if let Some((seg_offset, seg_secs, window_bytes)) =
                lookup_sidx_seek_window(&mp4_index.segments, seek_seconds, SEEK_PROBE_BYTES)
            {
                let first_seg_end = if total_size > 0 {
                    (seg_offset + window_bytes - 1).min(total_size - 1)
                } else {
                    seg_offset + window_bytes - 1
                };
                if seg_offset <= first_seg_end && !mp4_index.init_bytes.is_empty() {
                    let pre_seek_active = active.clone();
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
                    if !is_same_byte_stream(&pre_seek_active, &active) {
                        if matches!(live_mode, LiveStreamMode::Pcm { .. }) {
                            switched_on_seek = Some(active.clone());
                            seek_applied = true;
                            seek_start_secs = seek_seconds as f64;
                            first_payload = Some(Bytes::new());
                        } else {
                            return Err(StreamError::internal("Stream source changed during seek"));
                        }
                    } else {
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
                        let pre_extra = active.clone();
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
                            if is_same_byte_stream(&pre_extra, &active) && !extra.is_empty() {
                                if total_size == 0 {
                                    if let Some(t) = extra_total {
                                        total_size = t;
                                    }
                                }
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
                    let post_grow_key = format!("{}:{}", active.resolved_id, active.format_id);
                    self.mp4_init_cache.set(post_grow_key, mp4_index.clone());
                }
                next_offset = head.len() as u64;
                head
            }
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let worker_wake = Arc::new(tokio::sync::Notify::new());
        let commit_wake = Arc::new(tokio::sync::Notify::new());
        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: vec![worker_wake.clone(), commit_wake.clone()],
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(
            if matches!(live_mode, LiveStreamMode::Pcm { .. }) {
                6
            } else {
                3
            },
        );
        let bytes_emitted = Arc::new(AtomicU64::new(0));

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
        let ff_owned = ffmpeg_path.map(Path::to_path_buf);

        if let Some(switched_src) = switched_on_seek {
            let sample_rate = match live_mode {
                LiveStreamMode::Pcm { sample_rate } => sample_rate,
                _ => 48_000,
            };
            let ff = ff_owned.ok_or_else(|| StreamError::internal("ffmpeg unavailable"))?;
            let tx_cont = tx.clone();
            let cancel_rx_cont = cancel_rx.clone();
            let cancelled_cont = cancelled_bg.clone();
            let p_cont = pipeline.clone();
            let pref_c = pref_codec.clone();
            let fmt_p = fmt_pref.clone();
            let hint_c = hint_clone.clone();
            tokio::spawn(async move {
                p_cont
                    .stream_pcm_continuation(
                        switched_src,
                        &ff,
                        &pref_c,
                        &fmt_p,
                        &hint_c,
                        sample_rate,
                        seek_start_secs,
                        tx_cont,
                        fg_epoch,
                        cancelled_cont,
                        cancel_rx_cont,
                    )
                    .await;
            });
        } else {
            let pcm_trim_secs = if seek_applied && matches!(live_mode, LiveStreamMode::Pcm { .. }) {
                let delta = (seek_seconds as f64 - seek_start_secs).max(0.0);
                if delta > 0.05 {
                    seek_start_secs += delta;
                    delta
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let initial_pipe = match live_mode {
                LiveStreamMode::Pcm { sample_rate } => {
                    let ff = ffmpeg_path.ok_or_else(|| StreamError::internal("ffmpeg unavailable"))?;
                    let sr_str = sample_rate.to_string();
                    let trim_str = format!("{pcm_trim_secs:.3}");
                    let mut out_args: Vec<&str> = Vec::with_capacity(9);
                    if pcm_trim_secs > 0.0 {
                        out_args.push("-ss");
                        out_args.push(&trim_str);
                    }
                    out_args.extend_from_slice(&["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"]);
                    let (child, stdin_opt, stdout) = spawn_ffmpeg_pipe(
                        ff,
                        &["-f", "mp4", "-i", "pipe:0"],
                        &out_args,
                        true,
                    )
                    .map_err(StreamError::internal)?;
                    let stdin = stdin_opt.ok_or_else(|| StreamError::internal("ffmpeg stdin missing"))?;
                    let out_cancel = CancelSignal::combined(
                        Some(cancelled.clone()),
                        Some(cancel_rx.clone()),
                        Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                    );
                    let reader_handle = spawn_ffmpeg_stdout_reader(
                        child,
                        stdout,
                        tx.clone(),
                        out_cancel,
                        cancelled.clone(),
                        Some(bytes_emitted.clone()),
                    );
                    Some((stdin, reader_handle, sample_rate))
                }
                _ => None,
            };

            let (sink, comp_rx_opt) = if initial_pipe.is_some() {
                // Bounded ~2 MB compressed buffer for PCM mode; MSE mode writes directly to `tx`.
                let (comp_tx, comp_rx) = tokio::sync::mpsc::channel::<CompressedStreamEvent>(4);
                (LiveChunkSink::Pcm(comp_tx), Some(comp_rx))
            } else {
                (LiveChunkSink::Mse(tx.clone()), None)
            };
            let can_cache_tee = seek_seconds == 0
                && total_size > 0
                && total_size <= PROGRESSIVE_CACHE_THRESHOLD_BYTES
                && ff_owned.is_some();

            let is_pcm_mode = matches!(live_mode, LiveStreamMode::Pcm { .. });
            let p_prod = pipeline.clone();
            let prod_video_id = video_id.to_string();
            let mut prod_active = active.clone();
            let mut prod_failed = failed_clients;
            let prod_pref_codec = pref_codec.clone();
            let prod_fmt_pref = fmt_pref.clone();
            let prod_hint = hint_clone.clone();
            let prod_cancel = CancelSignal::combined(
                Some(cancelled_bg.clone()),
                Some(cancel_rx.clone()),
                Some((fg_epoch_rx.clone(), fg_epoch)),
            );
            let prod_ff = ff_owned.clone();
            let first_payload_prod = first_payload.clone();

            tokio::spawn(async move {
                let mut cancel = prod_cancel;
                let final_path = p_prod
                    .audio_disk_cache
                    .file_path(&prod_active.cache_filename);
                let mut part_guard = TempPartCleanupGuard { path: None };
                let mut part_file: Option<tokio::fs::File> = None;
                let mut tee_guard: Option<LiveTeeGuard> = None;

                if can_cache_tee && !final_path.exists() {
                    let already_active = {
                        let dl_guard = p_prod
                            .active_downloads
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let dl_busy = dl_guard.contains_key(&final_path);
                        drop(dl_guard);
                        if dl_busy {
                            true
                        } else {
                            let mut tee_set = p_prod
                                .active_live_tees
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            !tee_set.insert(final_path.clone())
                        }
                    };
                    if !already_active {
                        tee_guard = Some(LiveTeeGuard {
                            set: p_prod.active_live_tees.clone(),
                            key: final_path.clone(),
                        });
                        let tmp_seq = p_prod.temp_seq.fetch_add(1, Ordering::Relaxed);
                        let tmp_part = PathBuf::from(format!(
                            "{}.{}.{}.live.part",
                            final_path.display(),
                            now_ms(),
                            tmp_seq
                        ));
                        if let Ok(mut fh) = tokio::fs::File::create(&tmp_part).await {
                            if fh.write_all(&first_payload_prod).await.is_ok() {
                                part_guard.path = Some(tmp_part);
                                part_file = Some(fh);
                            } else {
                                let _ = tokio::fs::remove_file(&tmp_part).await;
                                tee_guard = None;
                            }
                        } else {
                            tee_guard = None;
                        }
                    }
                }

                if cancel.is_cancelled() {
                    return;
                }
                let sent_first = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => false,
                    res = sink.send_chunk(first_payload_prod) => res,
                };
                if !sent_first {
                    return;
                }

                let mut completed_cleanly = false;
                let mut chunks_sent: u32 = 0;

                if total_size > 0 {
                    let max_lookahead_chunks: usize = if is_pcm_mode {
                        2
                    } else if total_size > PROGRESSIVE_CACHE_THRESHOLD_BYTES {
                        3
                    } else {
                        4
                    };
                    const WORKERS_COUNT: usize = 2;

                    'outer: while next_offset < total_size && !cancel.is_cancelled() {
                        let mut ranges = Vec::new();
                        let mut s = next_offset;
                        let mut c_idx = chunks_sent;
                        while s < total_size {
                            let step = if c_idx < 2 {
                                EARLY_CHUNK_SIZE
                            } else {
                                CHUNK_SIZE
                            };
                            let e = (s + step - 1).min(total_size - 1);
                            ranges.push((s, e));
                            s = e + 1;
                            c_idx = c_idx.saturating_add(1);
                        }
                        let total_ranges = ranges.len();
                        let shared_ranges = Arc::new(ranges);
                        let ready_map: Arc<Mutex<HashMap<usize, Bytes>>> =
                            Arc::new(Mutex::new(HashMap::new()));
                        let next_fetch = Arc::new(AtomicUsize::new(0));
                        let next_commit_atomic = Arc::new(AtomicUsize::new(0));
                        let first_fail: Arc<StdMutex<Option<(usize, ChunkFail)>>> =
                            Arc::new(StdMutex::new(None));
                        let (batch_cancel_tx, _) = watch::channel(false);

                        let workers_n = total_ranges.min(WORKERS_COUNT);
                        let mut workers = Vec::with_capacity(workers_n);
                        for _ in 0..workers_n {
                            let http = p_prod.http.clone();
                            let url = prod_active.url.clone();
                            let hdrs = prod_active.headers.clone();
                            let avail_ms = prod_active.available_at_ms;
                            let sr = shared_ranges.clone();
                            let rm = ready_map.clone();
                            let nf = next_fetch.clone();
                            let nca = next_commit_atomic.clone();
                            let ff_fail = first_fail.clone();
                            let ww = worker_wake.clone();
                            let cw = commit_wake.clone();
                            let mut w_cancel = CancelSignal::combined(
                                cancel.flag.clone(),
                                Some(batch_cancel_tx.subscribe()),
                                cancel.epoch_rx.clone(),
                            );
                            workers.push(tokio::spawn(async move {
                                loop {
                                    if w_cancel.is_cancelled() {
                                        break;
                                    }
                                    let idx = nf.fetch_add(1, Ordering::Relaxed);
                                    if idx >= sr.len() {
                                        break;
                                    }
                                    {
                                        let fail_guard = ff_fail.lock().unwrap_or_else(|e| e.into_inner());
                                        if fail_guard.as_ref().is_some_and(|(fi, _)| *fi <= idx) {
                                            break;
                                        }
                                    }
                                    loop {
                                        let notified = cw.notified();
                                        if idx < nca.load(Ordering::Acquire).saturating_add(max_lookahead_chunks)
                                        {
                                            break;
                                        }
                                        if w_cancel.is_cancelled() {
                                            return;
                                        }
                                        {
                                            let fail_guard = ff_fail.lock().unwrap_or_else(|e| e.into_inner());
                                            if fail_guard.as_ref().is_some_and(|(fi, _)| *fi <= idx) {
                                                return;
                                            }
                                        }
                                        tokio::select! {
                                            biased;
                                            _ = w_cancel.cancelled() => return,
                                            _ = notified => {}
                                        }
                                    }

                                    if wait_until_ms_cancellable(avail_ms, Some(&mut w_cancel))
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                    let (rs, re) = sr[idx];
                                    let range = format!("bytes={rs}-{re}");
                                    match fetch_range_chunk_with_retry(
                                        &http,
                                        &url,
                                        &hdrs,
                                        Some(&range),
                                        Some(&mut w_cancel),
                                    )
                                    .await
                                    {
                                        Ok(ChunkFetchOutcome::Bytes { data, .. }) => {
                                            rm.lock().await.insert(idx, data);
                                            ww.notify_one();
                                        }
                                        Ok(ChunkFetchOutcome::Eof) => {
                                            record_earliest_chunk_fail(&ff_fail, idx, ChunkFail::Eof);
                                            ww.notify_one();
                                            break;
                                        }
                                        Ok(ChunkFetchOutcome::Forbidden) => {
                                            record_earliest_chunk_fail(
                                                &ff_fail,
                                                idx,
                                                ChunkFail::Forbidden,
                                            );
                                            ww.notify_one();
                                            break;
                                        }
                                        Err(e) => {
                                            if !w_cancel.is_cancelled() {
                                                record_earliest_chunk_fail(
                                                    &ff_fail,
                                                    idx,
                                                    ChunkFail::Err(e),
                                                );
                                                ww.notify_one();
                                            }
                                            break;
                                        }
                                    }
                                }
                            }));
                        }

                        let mut next_commit = 0usize;
                        let mut batch_switch: Option<ChunkFail> = None;

                        while next_commit < total_ranges {
                            if cancel.is_cancelled() {
                                let _ = batch_cancel_tx.send_replace(true);
                                commit_wake.notify_waiters();
                                for w in workers {
                                    let _ = w.await;
                                }
                                return;
                            }
                            let notified = worker_wake.notified();
                            if let Some(chunk) = ready_map.lock().await.remove(&next_commit) {
                                if chunk.is_empty() {
                                    batch_switch = Some(ChunkFail::Eof);
                                    break;
                                }
                                let (exp_s, exp_e) = shared_ranges[next_commit];
                                let expected_len = exp_e - exp_s + 1;
                                let len = chunk.len() as u64;
                                if let Some(ref mut fh) = part_file {
                                    if len != expected_len || fh.write_all(&chunk).await.is_err() {
                                        part_file = None;
                                        tee_guard = None;
                                        if let Some(p) = part_guard.disarm() {
                                            let _ = tokio::fs::remove_file(p).await;
                                        }
                                    }
                                }
                                next_offset += len;
                                chunks_sent = chunks_sent.saturating_add(1);
                                next_commit += 1;
                                next_commit_atomic.store(next_commit, Ordering::Release);
                                commit_wake.notify_waiters();

                                let send_ok = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => false,
                                    res = sink.send_chunk(chunk) => res,
                                };
                                if !send_ok {
                                    let _ = batch_cancel_tx.send_replace(true);
                                    commit_wake.notify_waiters();
                                    for w in workers {
                                        let _ = w.await;
                                    }
                                    return;
                                }
                                continue;
                            }

                            let fail_here = {
                                let guard = first_fail.lock().unwrap_or_else(|e| e.into_inner());
                                match *guard {
                                    Some((fi, ref f)) if fi == next_commit => Some(f.clone()),
                                    _ => None,
                                }
                            };
                            if let Some(f) = fail_here {
                                batch_switch = Some(f);
                                break;
                            }

                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => {
                                    let _ = batch_cancel_tx.send_replace(true);
                                    commit_wake.notify_waiters();
                                    for w in workers {
                                        let _ = w.await;
                                    }
                                    return;
                                }
                                _ = notified => {}
                            }
                        }

                        let _ = batch_cancel_tx.send_replace(true);
                        commit_wake.notify_waiters();
                        for w in workers {
                            let _ = w.await;
                        }

                        match batch_switch {
                            None => {
                                if next_offset >= total_size {
                                    completed_cleanly = true;
                                }
                                break 'outer;
                            }
                            Some(ChunkFail::Eof) => break 'outer,
                            Some(ChunkFail::Forbidden) | Some(ChunkFail::Err(_)) => {
                                let orig_err = match batch_switch {
                                    Some(ChunkFail::Err(s)) => Some(s),
                                    _ => None,
                                };
                                let refresh_fut = p_prod.refresh_after_403_opts(
                                    &prod_active,
                                    &mut prod_failed,
                                    &prod_pref_codec,
                                    &prod_fmt_pref,
                                    &prod_hint,
                                    false,
                                );
                                let refreshed_res = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return,
                                    res = refresh_fut => res,
                                };
                                match refreshed_res {
                                    Ok(refreshed) if is_same_byte_stream(&prod_active, &refreshed) => {
                                        prod_active = refreshed;
                                        continue 'outer;
                                    }
                                    Ok(refreshed) => {
                                        drop(part_file.take());
                                        drop(tee_guard.take());
                                        if let Some(p) = part_guard.disarm() {
                                            let _ = tokio::fs::remove_file(p).await;
                                        }
                                        sink.send_switch(refreshed).await;
                                        return;
                                    }
                                    Err(e) => {
                                        p_prod.evict_track_resolution_caches(
                                            &prod_video_id,
                                            &prod_pref_codec,
                                            &prod_fmt_pref,
                                            Some(&prod_active),
                                        );
                                        sink.send_error(std::io::Error::other(
                                            orig_err.unwrap_or(e.message),
                                        ))
                                        .await;
                                        return;
                                    }
                                }
                            }
                        }
                    }
                } else {
                    loop {
                        if cancel.is_cancelled() {
                            return;
                        }
                        let step = if chunks_sent < 2 {
                            EARLY_CHUNK_SIZE
                        } else {
                            CHUNK_SIZE
                        };
                        let end = next_offset + step - 1;
                        let range = format!("bytes={next_offset}-{end}");
                        match fetch_range_chunk_with_retry(
                            &p_prod.http,
                            &prod_active.url,
                            &prod_active.headers,
                            Some(&range),
                            Some(&mut cancel),
                        )
                        .await
                        {
                            Ok(ChunkFetchOutcome::Bytes { data: bytes, .. }) => {
                                if cancel.is_cancelled() || bytes.is_empty() {
                                    break;
                                }
                                let len = bytes.len() as u64;
                                next_offset += len;
                                chunks_sent = chunks_sent.saturating_add(1);
                                let send_ok = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => false,
                                    res = sink.send_chunk(bytes) => res,
                                };
                                if !send_ok {
                                    return;
                                }
                                if len < step {
                                    break;
                                }
                            }
                            Ok(ChunkFetchOutcome::Eof) => break,
                            Ok(ChunkFetchOutcome::Forbidden) | Err(_) => {
                                let refresh_fut = p_prod.refresh_after_403_opts(
                                    &prod_active,
                                    &mut prod_failed,
                                    &prod_pref_codec,
                                    &prod_fmt_pref,
                                    &prod_hint,
                                    false,
                                );
                                let refreshed_res = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return,
                                    res = refresh_fut => res,
                                };
                                match refreshed_res {
                                    Ok(refreshed) if is_same_byte_stream(&prod_active, &refreshed) => {
                                        prod_active = refreshed;
                                    }
                                    Ok(refreshed) => {
                                        sink.send_switch(refreshed).await;
                                        return;
                                    }
                                    Err(e) => {
                                        p_prod.evict_track_resolution_caches(
                                            &prod_video_id,
                                            &prod_pref_codec,
                                            &prod_fmt_pref,
                                            Some(&prod_active),
                                        );
                                        sink.send_error(std::io::Error::other(e.message)).await;
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }

                // If the full M4A downloaded cleanly from byte 0, remux to faststart cache in background
                if completed_cleanly {
                    if let Some(mut fh) = part_file.take() {
                        if fh.flush().await.is_ok() {
                            drop(fh);
                            if let (Some(part_p), Some(ff_p)) = (part_guard.disarm(), prod_ff) {
                                let remux_tee_guard = tee_guard.take();
                                tokio::spawn(async move {
                                    let _tee_guard = remux_tee_guard;
                                    let fast_seq = p_prod.temp_seq.fetch_add(1, Ordering::Relaxed);
                                    let fast_p = PathBuf::from(format!(
                                        "{}.{}.{}.fast.m4a",
                                        final_path.display(),
                                        now_ms(),
                                        fast_seq
                                    ));
                                    let remux_ok = !final_path.exists()
                                        && remux_to_faststart_m4a(&ff_p, &part_p, &fast_p)
                                            .await
                                            .is_ok()
                                        && std::fs::metadata(&fast_p)
                                            .map(|m| m.len() > 0)
                                            .unwrap_or(false)
                                        && !is_fragmented_mp4(&fast_p)
                                        && rename_part_to_final(&fast_p, &final_path).await.is_ok();
                                    let _ = tokio::fs::remove_file(&part_p).await;
                                    if !remux_ok {
                                        let _ = tokio::fs::remove_file(&fast_p).await;
                                    } else {
                                        p_prod
                                            .verified_cache_meta
                                            .delete(&final_path.to_string_lossy());
                                        p_prod.audio_disk_cache.prune_if_needed().await;
                                    }
                                });
                            }
                        }
                    }
                }
            });

            // Consumer / Feeder Task (only used in PCM mode; MSE mode writes directly to tx)
            if let Some(mut comp_rx) = comp_rx_opt {
                let p_feed = pipeline.clone();
                let feed_pref_codec = pref_codec;
                let feed_fmt_pref = fmt_pref;
                let feed_hint = hint_clone;
                let feed_cancelled_bg = cancelled_bg;
                let feed_cancel_rx = cancel_rx;
                let tx_ref = tx.clone();

                tokio::spawn(async move {
                    let mut bg_cancel = CancelSignal::combined(
                        Some(feed_cancelled_bg.clone()),
                        Some(feed_cancel_rx.clone()),
                        Some((fg_epoch_rx, fg_epoch)),
                    );
                    let mut pipe_state = initial_pipe;

                    loop {
                        let ev = tokio::select! {
                            biased;
                            _ = bg_cancel.cancelled() => break,
                            item = comp_rx.recv() => item,
                        };
                        let Some(ev) = ev else {
                            break;
                        };
                        match ev {
                            CompressedStreamEvent::Chunk(bytes) => {
                                let ok = match pipe_state {
                                    Some((ref mut stdin, _, _)) => tokio::select! {
                                        biased;
                                        _ = bg_cancel.cancelled() => false,
                                        res = stdin.write_all(&bytes) => res.is_ok(),
                                    },
                                    None => tokio::select! {
                                        biased;
                                        _ = bg_cancel.cancelled() => false,
                                        res = tx_ref.send(Ok(bytes)) => res.is_ok(),
                                    },
                                };
                                if !ok {
                                    break;
                                }
                            }
                            CompressedStreamEvent::SwitchSource(refreshed) => {
                                if let Some((stdin, reader_handle, sample_rate)) = pipe_state.take()
                                {
                                    drop(stdin);
                                    let _ = reader_handle.await;
                                    if bg_cancel.is_cancelled()
                                        || feed_cancelled_bg.load(Ordering::Acquire)
                                    {
                                        return;
                                    }
                                    let Some(ref ff) = ff_owned else {
                                        return;
                                    };
                                    let resume_secs = seek_start_secs
                                        + (bytes_emitted.load(Ordering::Acquire) as f64
                                            / (8.0 * sample_rate as f64));
                                    p_feed
                                        .stream_pcm_continuation(
                                            refreshed,
                                            ff,
                                            &feed_pref_codec,
                                            &feed_fmt_pref,
                                            &feed_hint,
                                            sample_rate,
                                            resume_secs,
                                            tx_ref,
                                            fg_epoch,
                                            feed_cancelled_bg,
                                            feed_cancel_rx,
                                        )
                                        .await;
                                    return;
                                } else {
                                    let _ = tx_ref
                                        .send(Err(std::io::Error::new(
                                            std::io::ErrorKind::PermissionDenied,
                                            "Mid-stream source switched",
                                        )))
                                        .await;
                                    return;
                                }
                            }
                            CompressedStreamEvent::Error(e) => {
                                if !bg_cancel.is_cancelled() {
                                    let _ = tx_ref.send(Err(e)).await;
                                }
                                break;
                            }
                        }
                    }
                });
            }
        }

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

        let pacer = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => Some(StreamPacer::pcm(sample_rate)),
            LiveStreamMode::Mse if total_size > PROGRESSIVE_CACHE_THRESHOLD_BYTES => {
                Some(StreamPacer::long_mse())
            }
            _ => None,
        };

        Ok(self.build_live_stream_response(headers, first_chunk, rx, cancel_guard, pacer))
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    async fn stream_pcm_continuation(
        self: &Arc<Self>,
        initial_source: ResolvedAudio,
        ffmpeg_path: &Path,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        sample_rate: u32,
        resume_secs: f64,
        tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
        fg_epoch: u64,
        cancelled: Arc<AtomicBool>,
        cancel_rx: watch::Receiver<bool>,
    ) {
        if initial_source.duration > 0
            && resume_secs >= (initial_source.duration as f64 - 0.5).max(0.0)
        {
            return;
        }
        let mut active = initial_source;
        let mut failed_clients: Vec<String> = Vec::new();
        let mut cancel = CancelSignal::combined(
            Some(cancelled.clone()),
            Some(cancel_rx.clone()),
            Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
        );
        if cancel.is_cancelled() {
            return;
        }

        let sr_str = sample_rate.to_string();
        let seek_str = format!("{:.3}", resume_secs.max(0.0));
        let send_cont_err = |cur: &ResolvedAudio, msg: String| {
            self.evict_track_resolution_caches(
                &cur.original_id,
                preferred_codec,
                format_pref,
                Some(cur),
            );
            let tx_err = tx.clone();
            async move {
                let _ = tx_err.send(Err(std::io::Error::other(msg))).await;
            }
        };

        // 1. HLS fallback continuation (jumps directly to the segment covering `resume_secs`)
        if let Some(ref hls) = active.hls {
            if active.url.contains(".m3u8") || active.total_size == 0 {
                if wait_until_ms_cancellable(hls.available_at_ms, Some(&mut cancel))
                    .await
                    .is_err()
                {
                    if !cancel.is_cancelled() {
                        send_cont_err(&active, "HLS source wait cancelled".to_string()).await;
                    }
                    return;
                }
                let hls_list = match fetch_hls_segments_list(
                    &self.http,
                    hls,
                    Some(&mut cancel),
                    "Download superseded",
                )
                .await
                {
                    Ok(list) => list,
                    Err(e) => {
                        if !cancel.is_cancelled() && e != "Download superseded" {
                            send_cont_err(&active, e).await;
                        }
                        return;
                    }
                };
                if hls_list.seg_urls.is_empty() || cancel.is_cancelled() {
                    if !cancel.is_cancelled() {
                        send_cont_err(&active, "HLS playlist empty".to_string()).await;
                    }
                    return;
                }

                let (start_idx, seg_start_secs) = compute_hls_seek_start(
                    hls_list.seg_urls.len(),
                    &hls_list.seg_durations,
                    active.duration,
                    resume_secs.max(0.0),
                );
                let trim_secs = (resume_secs - seg_start_secs).max(0.0);
                let trim_str = format!("{trim_secs:.3}");
                let mut feed_urls = Vec::with_capacity(
                    hls_list.seg_urls.len().saturating_sub(start_idx)
                        + usize::from(hls_list.is_fmp4 && hls_list.init_url.is_some()),
                );
                if hls_list.is_fmp4 {
                    if let Some(init_u) = hls_list.init_url {
                        feed_urls.push(init_u);
                    }
                }
                feed_urls.extend(hls_list.seg_urls.into_iter().skip(start_idx));

                let in_fmt = if hls_list.is_fmp4 { "mp4" } else { "aac" };
                let mut out_args: Vec<&str> = Vec::with_capacity(9);
                if trim_secs > 0.05 {
                    out_args.push("-ss");
                    out_args.push(&trim_str);
                }
                out_args.extend_from_slice(&["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"]);
                let (child, stdin_opt, stdout) =
                    match spawn_ffmpeg_pipe(ffmpeg_path, &["-f", in_fmt, "-i", "pipe:0"], &out_args, true)
                    {
                        Ok(res) => res,
                        Err(e) => {
                            send_cont_err(&active, e).await;
                            return;
                        }
                    };
                let Some(stdin) = stdin_opt else {
                    send_cont_err(&active, "ffmpeg stdin missing".to_string()).await;
                    return;
                };
                let out_cancel = CancelSignal::combined(
                    Some(cancelled.clone()),
                    Some(cancel_rx.clone()),
                    Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                let cont_emitted = Arc::new(AtomicU64::new(0));
                let reader_handle = spawn_ffmpeg_stdout_reader(
                    child,
                    stdout,
                    tx.clone(),
                    out_cancel,
                    cancelled.clone(),
                    Some(cont_emitted.clone()),
                );
                let notify = Arc::new(tokio::sync::Notify::new());
                let feed_prog = Arc::new(tokio::sync::Notify::new());
                drive_hls_segment_feed(
                    self.http.clone(),
                    hls.headers.clone(),
                    feed_urls,
                    stdin,
                    tx.clone(),
                    cancelled.clone(),
                    cancel_rx.clone(),
                    self.foreground_epoch_tx.clone(),
                    fg_epoch,
                    notify,
                    feed_prog,
                )
                .await;
                let _ = reader_handle.await;
                if cont_emitted.load(Ordering::Acquire) == 0 && !cancel.is_cancelled() {
                    send_cont_err(&active, "HLS PCM continuation produced no audio".to_string()).await;
                }
                return;
            }
        }

        // 2. Direct M4A continuation (uses sidx fast-seek + sub-segment trim when available)
        if active.ext == "m4a" {
            let mut total_size = if active.total_size > 0 {
                active.total_size
            } else {
                extract_clen_from_url(&active.url)
            };
            let head_end = if total_size > 0 {
                (128 * 1024 - 1).min(total_size - 1)
            } else {
                128 * 1024 - 1
            };
            let (head_bytes, head_total) = match self
                .fetch_chunk_with_403_refresh(
                    &mut active,
                    &mut failed_clients,
                    preferred_codec,
                    format_pref,
                    hint,
                    &format!("bytes=0-{head_end}"),
                    Some(&mut cancel),
                )
                .await
            {
                Ok(res) => res,
                Err(e) => {
                    if !cancel.is_cancelled() && e.message != "Download superseded" {
                        send_cont_err(&active, e.message).await;
                    }
                    return;
                }
            };
            if total_size == 0 {
                if let Some(t) = head_total {
                    total_size = t;
                }
            }
            if active.ext == "m4a" && !head_bytes.is_empty() {
                let mp4_idx = parse_mp4_init_and_sidx(&head_bytes);
                let mut start_offset = head_bytes.len() as u64;
                let mut initial_bytes = head_bytes;
                let mut trim_secs = resume_secs.max(0.0);

                if mp4_idx.is_fmp4 && !mp4_idx.init_bytes.is_empty() {
                    if let Some((seg_offset, seg_secs)) =
                        lookup_sidx_seek(&mp4_idx.segments, resume_secs.floor().max(0.0) as u64)
                    {
                        if total_size == 0 || seg_offset < total_size {
                            let seg_end = if total_size > 0 {
                                (seg_offset + 256 * 1024 - 1).min(total_size - 1)
                            } else {
                                seg_offset + 256 * 1024 - 1
                            };
                            if let Ok((seg_chunk, _)) = self
                                .fetch_chunk_with_403_refresh(
                                    &mut active,
                                    &mut failed_clients,
                                    preferred_codec,
                                    format_pref,
                                    hint,
                                    &format!("bytes={seg_offset}-{seg_end}"),
                                    Some(&mut cancel),
                                )
                                .await
                            {
                                if !seg_chunk.is_empty() {
                                    let mut combined = Vec::with_capacity(
                                        mp4_idx.init_bytes.len() + seg_chunk.len(),
                                    );
                                    combined.extend_from_slice(&mp4_idx.init_bytes);
                                    combined.extend_from_slice(&seg_chunk);
                                    initial_bytes = Bytes::from(combined);
                                    start_offset = seg_offset + seg_chunk.len() as u64;
                                    trim_secs = (resume_secs - seg_secs).max(0.0);
                                }
                            }
                        }
                    }
                }

                let trim_str = format!("{trim_secs:.3}");
                let mut out_args: Vec<&str> = Vec::with_capacity(9);
                if trim_secs > 0.05 {
                    out_args.push("-ss");
                    out_args.push(&trim_str);
                }
                out_args.extend_from_slice(&["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"]);
                let (child, stdin_opt, stdout) =
                    match spawn_ffmpeg_pipe(ffmpeg_path, &["-f", "mp4", "-i", "pipe:0"], &out_args, true)
                    {
                        Ok(res) => res,
                        Err(e) => {
                            send_cont_err(&active, e).await;
                            return;
                        }
                    };
                let Some(mut stdin) = stdin_opt else {
                    send_cont_err(&active, "ffmpeg stdin missing".to_string()).await;
                    return;
                };
                let out_cancel = CancelSignal::combined(
                    Some(cancelled.clone()),
                    Some(cancel_rx.clone()),
                    Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                let cont_emitted = Arc::new(AtomicU64::new(0));
                let reader_handle = spawn_ffmpeg_stdout_reader(
                    child,
                    stdout,
                    tx.clone(),
                    out_cancel,
                    cancelled.clone(),
                    Some(cont_emitted.clone()),
                );
                let ok_init = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => false,
                    res = stdin.write_all(&initial_bytes) => res.is_ok(),
                };
                if ok_init {
                    let mut cur_off = start_offset;
                    while !cancel.is_cancelled() && (total_size == 0 || cur_off < total_size) {
                        let end = if total_size > 0 {
                            (cur_off + 512 * 1024 - 1).min(total_size - 1)
                        } else {
                            cur_off + 512 * 1024 - 1
                        };
                        match fetch_range_chunk_with_retry(
                            &self.http,
                            &active.url,
                            &active.headers,
                            Some(&format!("bytes={cur_off}-{end}")),
                            Some(&mut cancel),
                        )
                        .await
                        {
                            Ok(ChunkFetchOutcome::Bytes { data, .. }) if !data.is_empty() => {
                                let len = data.len() as u64;
                                cur_off += len;
                                let write_ok = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => false,
                                    res = stdin.write_all(&data) => res.is_ok(),
                                };
                                if !write_ok || (total_size == 0 && len < 512 * 1024) {
                                    break;
                                }
                            }
                            Ok(ChunkFetchOutcome::Eof) | Ok(ChunkFetchOutcome::Bytes { .. }) => break,
                            Ok(ChunkFetchOutcome::Forbidden) => {
                                send_cont_err(&active, "Upstream HTTP 403".to_string()).await;
                                break;
                            }
                            Err(e) => {
                                if !cancel.is_cancelled() {
                                    send_cont_err(&active, e).await;
                                }
                                break;
                            }
                        }
                    }
                }
                drop(stdin);
                let _ = reader_handle.await;
                if cont_emitted.load(Ordering::Acquire) == 0 && !cancel.is_cancelled() {
                    send_cont_err(&active, "M4A PCM continuation produced no audio".to_string()).await;
                }
                return;
            }
        }

        // 3. Generic pipe-decodable stream continuation (WebM / MP3 / FLAC / WAV / OGG)
        // Prefer direct FFmpeg HTTP Range-seek for non-WebM sources when seeking >2s.
        if is_pipe_decodable_ext(&active.ext) {
            let in_fmt = ffmpeg_input_format_for_ext(&active.ext);
            if resume_secs > 2.0 && active.ext != "webm" && !active.url.is_empty() {
                let in_args =
                    build_ffmpeg_http_input_args(Some(&seek_str), in_fmt, &active.url, &active.headers);
                let in_refs: Vec<&str> = in_args.iter().map(String::as_str).collect();
                if let Ok((child, _, stdout)) = spawn_ffmpeg_pipe(
                    ffmpeg_path,
                    &in_refs,
                    &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                    false,
                ) {
                    let out_cancel = CancelSignal::combined(
                        Some(cancelled.clone()),
                        Some(cancel_rx.clone()),
                        Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                    );
                    let cont_emitted = Arc::new(AtomicU64::new(0));
                    let reader_handle = spawn_ffmpeg_stdout_reader(
                        child,
                        stdout,
                        tx.clone(),
                        out_cancel,
                        cancelled.clone(),
                        Some(cont_emitted.clone()),
                    );
                    let _ = reader_handle.await;
                    if cont_emitted.load(Ordering::Acquire) > 0 || cancel.is_cancelled() {
                        return;
                    }
                }
            }

            let (child, stdin_opt, stdout) = match spawn_ffmpeg_pipe(
                ffmpeg_path,
                &["-f", in_fmt, "-i", "pipe:0"],
                &["-ss", &seek_str, "-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                true,
            ) {
                Ok(res) => res,
                Err(e) => {
                    send_cont_err(&active, e).await;
                    return;
                }
            };
            let Some(mut stdin) = stdin_opt else {
                send_cont_err(&active, "ffmpeg stdin missing".to_string()).await;
                return;
            };
            let out_cancel = CancelSignal::combined(
                Some(cancelled.clone()),
                Some(cancel_rx),
                Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
            );
            let cont_emitted = Arc::new(AtomicU64::new(0));
            let reader_handle = spawn_ffmpeg_stdout_reader(
                child,
                stdout,
                tx.clone(),
                out_cancel,
                cancelled,
                Some(cont_emitted.clone()),
            );
            let mut cursor: u64 = 0;
            let mut expected_total: Option<u64> = if active.total_size > 0 {
                Some(active.total_size)
            } else {
                None
            };
            let mut resumes_left = 4u8;
            while !cancel.is_cancelled() {
                let range_str = format!("bytes={cursor}-");
                let upstream_res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    r = self.fetch_upstream_with_retry(&active, Some(&range_str)) => r,
                };
                let upstream = match upstream_res {
                    Ok(u) => u,
                    Err(e) => {
                        if !cancel.is_cancelled() {
                            send_cont_err(&active, e.message).await;
                        }
                        break;
                    }
                };
                if !upstream.status().is_success() {
                    if !cancel.is_cancelled() {
                        send_cont_err(&active, format!("Upstream HTTP {}", upstream.status())).await;
                    }
                    break;
                }
                if expected_total.is_none() {
                    expected_total = upstream
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range_total)
                        .or_else(|| {
                            if upstream.status().as_u16() == 200 {
                                upstream
                                    .headers()
                                    .get(header::CONTENT_LENGTH)
                                    .and_then(|v| v.to_str().ok())
                                    .and_then(|s| s.trim().parse::<u64>().ok())
                            } else {
                                None
                            }
                        });
                }
                use futures::StreamExt;
                let mut bs = upstream.bytes_stream();
                let mut need_resume = false;
                while !cancel.is_cancelled() {
                    let next_item = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        item = bs.next() => item,
                    };
                    match next_item {
                        Some(Ok(chunk)) if !chunk.is_empty() => {
                            cursor += chunk.len() as u64;
                            let write_ok = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => false,
                                res = stdin.write_all(&chunk) => res.is_ok(),
                            };
                            if !write_ok {
                                drop(stdin);
                                let _ = reader_handle.await;
                                return;
                            }
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(e)) => {
                            if expected_total.is_none_or(|t| cursor < t) && resumes_left > 0 {
                                need_resume = true;
                            } else if !cancel.is_cancelled() {
                                send_cont_err(&active, e.to_string()).await;
                            }
                            break;
                        }
                        None => {
                            if expected_total.is_some_and(|t| cursor < t) && resumes_left > 0 {
                                need_resume = true;
                            }
                            break;
                        }
                    }
                }
                if !need_resume {
                    break;
                }
                resumes_left -= 1;
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            drop(stdin);
            let _ = reader_handle.await;
            if cont_emitted.load(Ordering::Acquire) == 0 && !cancel.is_cancelled() {
                send_cont_err(&active, "PCM continuation produced no audio".to_string()).await;
            }
            return;
        }

        if !cancel.is_cancelled() {
            send_cont_err(&active, format!("Unsupported continuation format: {}", active.ext)).await;
        }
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
        mut pacer: Option<StreamPacer>,
    ) -> Response {
        self.telemetry.active_streams.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveStreamGuard {
            telemetry: self.telemetry.clone(),
        };
        if let Some(ref c) = first_chunk {
            self.telemetry
                .bytes_streamed
                .fetch_add(c.len() as u64, Ordering::Relaxed);
            if let Some(ref mut p) = pacer {
                let _ = p.delay_for_len(c.len());
            }
        }

        struct LiveStreamState {
            rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
            telemetry: Arc<TelemetryState>,
            pacer: Option<StreamPacer>,
            _cancel_guard: LiveCancelGuard,
            _guard: ActiveStreamGuard,
        }

        let state = LiveStreamState {
            rx,
            telemetry: self.telemetry.clone(),
            pacer,
            _cancel_guard: cancel_guard,
            _guard: guard,
        };
        let rest_stream = stream::unfold(state, |mut st| async move {
            match st.rx.recv().await {
                Some(Ok(bytes)) => {
                    if let Some(ref mut p) = st.pacer {
                        p.pace(bytes.len()).await;
                    }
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

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(6);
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
        spawn_ffmpeg_stdout_reader(child, stdout, tx, out_cancel, cancelled, None);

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

        Ok(self.build_live_stream_response(
            headers,
            Some(first_chunk),
            rx,
            cancel_guard,
            Some(StreamPacer::pcm(sample_rate)),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_webm_seek_index(
        self: &Arc<Self>,
        active: &mut ResolvedAudio,
        failed_clients: &mut Vec<String>,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        cancel: &mut CancelSignal,
    ) -> Result<Option<WebmInitIndex>, String> {
        const WEBM_HEAD_PROBE_BYTES: u64 = 128 * 1024;
        const WEBM_MAX_CUES_PROBE_BYTES: u64 = 4 * 1024 * 1024;

        let key = format!("{}:{}", active.resolved_id, active.format_id);
        if let Some(cached) = self.webm_init_cache.get(&key) {
            if !cached.cues.is_empty() || !cached.has_cues {
                return Ok(Some(cached));
            }
        }

        let mut total_size = if active.total_size > 0 {
            active.total_size
        } else {
            extract_clen_from_url(&active.url)
        };
        let head_end = if total_size > 0 {
            (WEBM_HEAD_PROBE_BYTES - 1).min(total_size - 1)
        } else {
            WEBM_HEAD_PROBE_BYTES - 1
        };
        let pre = active.clone();
        let (head_bytes, head_total) = self
            .fetch_chunk_with_403_refresh(
                active,
                failed_clients,
                preferred_codec,
                format_pref,
                hint,
                &format!("bytes=0-{head_end}"),
                Some(cancel),
            )
            .await
            .map_err(|e| e.message)?;
        if !is_same_byte_stream(&pre, active) || active.ext != "webm" {
            return Ok(None);
        }
        if total_size == 0 {
            if let Some(t) = head_total {
                total_size = t;
            }
        }
        if head_bytes.is_empty() {
            return Ok(None);
        }

        let mut idx = parse_webm_init_and_cues(&head_bytes);
        if idx.cues.is_empty() {
            if let Some(cues_off) = idx.cues_file_offset {
                if cues_off < WEBM_HEAD_PROBE_BYTES
                    && idx.cues_end_offset > WEBM_HEAD_PROBE_BYTES
                    && idx.cues_end_offset <= WEBM_MAX_CUES_PROBE_BYTES
                {
                    let end = if total_size > 0 {
                        (idx.cues_end_offset - 1).min(total_size - 1)
                    } else {
                        idx.cues_end_offset - 1
                    };
                    if let Ok((full_head, _)) = self
                        .fetch_chunk_with_403_refresh(
                            active,
                            failed_clients,
                            preferred_codec,
                            format_pref,
                            hint,
                            &format!("bytes=0-{end}"),
                            Some(cancel),
                        )
                        .await
                    {
                        if is_same_byte_stream(&pre, active) && !full_head.is_empty() {
                            idx = parse_webm_init_and_cues(&full_head);
                        }
                    }
                } else if cues_off >= WEBM_HEAD_PROBE_BYTES {
                    let probe_end = if total_size > 0 {
                        (cues_off + WEBM_HEAD_PROBE_BYTES - 1).min(total_size - 1)
                    } else {
                        cues_off + WEBM_HEAD_PROBE_BYTES - 1
                    };
                    if probe_end >= cues_off {
                        if let Ok((mut cues_bytes, cues_total_opt)) = self
                            .fetch_chunk_with_403_refresh(
                                active,
                                failed_clients,
                                preferred_codec,
                                format_pref,
                                hint,
                                &format!("bytes={cues_off}-{probe_end}"),
                                Some(cancel),
                            )
                            .await
                        {
                            if total_size == 0 {
                                if let Some(t) = cues_total_opt {
                                    total_size = t;
                                }
                            }
                            if let (Some((cid, cil)), Some((csz_opt, csl))) = (
                                read_ebml_id(&cues_bytes, 0),
                                read_ebml_id(&cues_bytes, 0)
                                    .and_then(|(_, il)| read_ebml_size(&cues_bytes, il)),
                            ) {
                                if cid == 0x1C53BB6B {
                                    if let Some(csz) = csz_opt {
                                        let elem_end = (cues_off + cil as u64 + csl as u64 + csz)
                                            .min(cues_off + WEBM_MAX_CUES_PROBE_BYTES);
                                        let full_end = if total_size > 0 {
                                            elem_end.saturating_sub(1).min(total_size - 1)
                                        } else {
                                            elem_end.saturating_sub(1)
                                        };
                                        if full_end > probe_end {
                                            if let Ok((more_cues, _)) = self
                                                .fetch_chunk_with_403_refresh(
                                                    active,
                                                    failed_clients,
                                                    preferred_codec,
                                                    format_pref,
                                                    hint,
                                                    &format!("bytes={cues_off}-{full_end}"),
                                                    Some(cancel),
                                                )
                                                .await
                                            {
                                                cues_bytes = more_cues;
                                            }
                                        }
                                    }
                                }
                            }
                            if is_same_byte_stream(&pre, active) && !cues_bytes.is_empty() {
                                let parsed_cues = parse_webm_cues_block(
                                    &cues_bytes,
                                    idx.seg_payload_offset,
                                    idx.timecode_scale_ns,
                                );
                                if !parsed_cues.is_empty() {
                                    idx.has_cues = true;
                                    idx.cues = parsed_cues;
                                }
                            }
                        }
                    }
                }
            }
        }

        if idx.is_webm && !idx.init_bytes.is_empty() {
            let store_key = format!("{}:{}", active.resolved_id, active.format_id);
            self.webm_init_cache.set(store_key, idx.clone());
        }
        Ok(Some(idx))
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
        let mut init_cancel =
            CancelSignal::from_epoch_rx(self.foreground_epoch_tx.subscribe(), fg_epoch);

        let mut initial_cursor: u64 = 0;
        let mut webm_prepend_init: Option<Bytes> = None;
        let mut webm_duration_secs: Option<f64> = None;
        let mut seek_start_secs: f64 = seek_seconds as f64;
        let mut webm_trim_secs: f64 = 0.0;
        let mut switched_on_seek: Option<ResolvedAudio> = None;

        if seek_seconds > 0 && active.ext == "webm" {
            let pre_probe = active.clone();
            match self
                .resolve_webm_seek_index(
                    &mut active,
                    &mut failed_clients,
                    preferred_codec,
                    format_pref,
                    hint,
                    &mut init_cancel,
                )
                .await
            {
                Ok(Some(webm_idx))
                    if is_same_byte_stream(&pre_probe, &active)
                        && !webm_idx.init_bytes.is_empty() =>
                {
                    if webm_idx.duration_secs > 0.0 {
                        webm_duration_secs = Some(webm_idx.duration_secs);
                    }
                    if let Some((cluster_off, cue_secs)) =
                        lookup_webm_cue_seek(&webm_idx.cues, seek_seconds)
                    {
                        initial_cursor = cluster_off;
                        webm_prepend_init = Some(webm_idx.init_bytes);
                        let delta = (seek_seconds as f64 - cue_secs).max(0.0);
                        if delta > 0.05 {
                            webm_trim_secs = delta;
                            seek_start_secs = seek_seconds as f64;
                        } else {
                            webm_trim_secs = 0.0;
                            seek_start_secs = cue_secs;
                        }
                    }
                }
                Ok(_) if !is_same_byte_stream(&pre_probe, &active) => {
                    switched_on_seek = Some(active.clone());
                }
                Ok(_) => {}
                Err(e) => return Err(e),
            }
        }

        let probe_only_head = switched_on_seek.is_none()
            && seek_seconds > 2
            && active.ext != "webm"
            && initial_cursor == 0;
        let known_total = if active.total_size > 0 {
            active.total_size
        } else {
            extract_clen_from_url(&active.url)
        };
        let use_chunked_ranges = !probe_only_head
            && (initial_cursor > 0
                || (known_total > 256 * 1024 && active.url.contains("googlevideo.com")));
        let init_window: u64 = if initial_cursor > 0 && active.ext == "webm" {
            384 * 1024
        } else {
            256 * 1024
        };
        let mut initial_chunk_end: Option<u64> = None;
        let init_range = if use_chunked_ranges {
            let end = if known_total > initial_cursor {
                (initial_cursor + init_window - 1).min(known_total - 1)
            } else {
                initial_cursor + init_window - 1
            };
            initial_chunk_end = Some(end);
            format!("bytes={initial_cursor}-{end}")
        } else if initial_cursor > 0 {
            format!("bytes={initial_cursor}-")
        } else if probe_only_head {
            "bytes=0-0".to_string()
        } else {
            "bytes=0-".to_string()
        };

        let mut upstream_opt: Option<reqwest::Response> = None;
        if switched_on_seek.is_none() {
            let pre_fetch = active.clone();
            let mut upstream = self
                .fetch_upstream_with_retry(&active, Some(&init_range))
                .await
                .map_err(|e| e.message)?;

            if upstream.status().as_u16() == 416 && probe_only_head {
                upstream = self
                    .fetch_upstream_with_retry(&active, Some("bytes=0-"))
                    .await
                    .map_err(|e| e.message)?;
            }

            for _ in 0..2 {
                if upstream.status().as_u16() != 403 {
                    break;
                }
                active = self
                    .refresh_after_403(&active, &mut failed_clients, preferred_codec, format_pref, hint)
                    .await
                    .map_err(|e| e.message)?;
                if !is_same_byte_stream(&pre_fetch, &active) && seek_seconds > 0 {
                    switched_on_seek = Some(active.clone());
                    break;
                }
                upstream = self
                    .fetch_upstream_with_retry(&active, Some(&init_range))
                    .await
                    .map_err(|e| e.message)?;
            }

            if switched_on_seek.is_none() {
                if !upstream.status().is_success() {
                    return Err(format!(
                        "Upstream {} HTTP {}",
                        active.ext.to_ascii_uppercase(),
                        upstream.status()
                    ));
                }
                upstream_opt = Some(upstream);
            }
        }

        let in_fmt = ffmpeg_input_format_for_ext(&active.ext);
        let final_url = upstream_opt
            .as_ref()
            .map(|u| u.url().to_string())
            .unwrap_or_default();
        let accepts_ranges = upstream_opt.as_ref().is_some_and(|u| {
            u.status().as_u16() == 206
                || u.headers()
                    .get(header::ACCEPT_RANGES)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.eq_ignore_ascii_case("bytes"))
        });
        let sr_str = sample_rate.to_string();
        let seek_str = seek_seconds.to_string();
        let webm_trim_str = format!("{webm_trim_secs:.3}");

        // Let FFmpeg HTTP Range-seek directly whenever seeking >2s (or large files >8MB) on
        // range-supporting non-WebM sources so seeking does not download/decode from 0:00.
        let use_http_seek = switched_on_seek.is_none()
            && webm_prepend_init.is_none()
            && seek_seconds > 0
            && accepts_ranges
            && active.ext != "webm"
            && !final_url.is_empty()
            && (seek_seconds > 2 || active.total_size > 8 * 1024 * 1024);

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(6);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_guard = LiveCancelGuard {
            cancelled: cancelled.clone(),
            cancel_tx,
            notifies: Vec::new(),
        };

        if let Some(switched_src) = switched_on_seek {
            let p_cont = self.clone();
            let ff_owned = ffmpeg_path.to_path_buf();
            let pref_c = preferred_codec.to_string();
            let fmt_p = format_pref.to_string();
            let hint_c = hint.clone();
            let tx_cont = tx.clone();
            let cancelled_cont = cancelled.clone();
            let cancel_rx_cont = cancel_rx.clone();
            tokio::spawn(async move {
                p_cont
                    .stream_pcm_continuation(
                        switched_src,
                        &ff_owned,
                        &pref_c,
                        &fmt_p,
                        &hint_c,
                        sample_rate,
                        seek_seconds as f64,
                        tx_cont,
                        fg_epoch,
                        cancelled_cont,
                        cancel_rx_cont,
                    )
                    .await;
            });
        } else {
            let (child, stdin_opt, stdout) = if use_http_seek {
                upstream_opt.take();
                let in_args = build_ffmpeg_http_input_args(
                    Some(&seek_str),
                    in_fmt,
                    &final_url,
                    &active.headers,
                );
                let in_refs: Vec<&str> = in_args.iter().map(String::as_str).collect();
                spawn_ffmpeg_pipe(
                    ffmpeg_path,
                    &in_refs,
                    &["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"],
                    false,
                )?
            } else {
                let mut out_args: Vec<&str> = Vec::with_capacity(9);
                if webm_prepend_init.is_some() {
                    if webm_trim_secs > 0.0 {
                        out_args.push("-ss");
                        out_args.push(&webm_trim_str);
                    }
                } else if seek_seconds > 0 {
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

            let out_cancel = CancelSignal::combined(
                Some(cancelled.clone()),
                Some(cancel_rx.clone()),
                Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
            );
            let bytes_emitted = Arc::new(AtomicU64::new(0));
            let initial_reader_handle = spawn_ffmpeg_stdout_reader(
                child,
                stdout,
                tx.clone(),
                out_cancel,
                cancelled.clone(),
                Some(bytes_emitted.clone()),
            );

            if let (Some(mut stdin), Some(upstream)) = (stdin_opt, upstream_opt.take()) {
                let (comp_tx, mut comp_rx) = tokio::sync::mpsc::channel::<CompressedStreamEvent>(6);
                let initial_total = upstream
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range_total)
                    .or_else(|| {
                        if upstream.status().as_u16() == 200 {
                            upstream
                                .headers()
                                .get(header::CONTENT_LENGTH)
                                .and_then(|v| v.to_str().ok())
                                .and_then(|s| s.trim().parse::<u64>().ok())
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        if active.total_size > 0 {
                            Some(active.total_size)
                        } else {
                            None
                        }
                    });

                let p_prod = self.clone();
                let mut prod_active = active.clone();
                let mut prod_failed = failed_clients;
                let prod_pref_codec = preferred_codec.to_string();
                let prod_fmt_pref = format_pref.to_string();
                let prod_hint = hint.clone();
                let mut prod_cancel = CancelSignal::combined(
                    Some(cancelled.clone()),
                    Some(cancel_rx.clone()),
                    Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                let capture_webm_key = if initial_cursor == 0 && prod_active.ext == "webm" {
                    let k = format!("{}:{}", prod_active.resolved_id, prod_active.format_id);
                    if self.webm_init_cache.get(&k).is_none() {
                        Some(k)
                    } else {
                        None
                    }
                } else {
                    None
                };

                // Reader task drains upstream at full speed into a bounded ~12MB compressed channel
                // and transparently resumes with HTTP Range on mid-stream drops or 403 gates.
                tokio::spawn(async move {
                    use futures::StreamExt;
                    let mut cur_upstream = upstream;
                    let mut cur_accepts_ranges =
                        accepts_ranges || cur_upstream.status().as_u16() == 206;
                    let mut chunk_target_end: Option<u64> = if cur_upstream.status().as_u16() == 206 {
                        initial_chunk_end
                    } else {
                        None
                    };
                    let prod_chunked_ranges = use_chunked_ranges;
                    let mut expected_total = initial_total;
                    let mut cursor: u64 = initial_cursor;
                    let mut resumes_left = 5u8;
                    let mut sent_any = false;
                    let mut webm_head_cap: Option<(String, Vec<u8>)> =
                        capture_webm_key.map(|k| (k, Vec::with_capacity(64 * 1024)));

                    loop {
                        let mut bs = cur_upstream.bytes_stream();
                        let mut pending = Vec::<u8>::new();
                        let mut need_resume = false;
                        let mut stream_err: Option<String> = None;

                        while !prod_cancel.is_cancelled() {
                            let next_item = tokio::select! {
                                biased;
                                _ = prod_cancel.cancelled() => break,
                                item = bs.next() => item,
                            };
                            match next_item {
                                Some(Ok(chunk)) => {
                                    if chunk.is_empty() {
                                        continue;
                                    }
                                    if let Some((ref k, ref mut cap)) = webm_head_cap {
                                        let need = (128 * 1024usize).saturating_sub(cap.len());
                                        if need > 0 {
                                            let take = need.min(chunk.len());
                                            cap.extend_from_slice(&chunk[..take]);
                                        }
                                        if cap.len() >= 128 * 1024 {
                                            let parsed = parse_webm_init_and_cues(cap);
                                            if parsed.is_webm && !parsed.init_bytes.is_empty() {
                                                p_prod.webm_init_cache.set(k.clone(), parsed);
                                            }
                                            webm_head_cap = None;
                                        }
                                    }
                                    cursor += chunk.len() as u64;
                                    pending.extend_from_slice(&chunk);
                                    let flush_thresh = if sent_any { 32 * 1024 } else { 16 * 1024 };
                                    if pending.len() >= flush_thresh {
                                        let out = Bytes::from(std::mem::take(&mut pending));
                                        let send_ok = tokio::select! {
                                            biased;
                                            _ = prod_cancel.cancelled() => false,
                                            res = comp_tx.send(CompressedStreamEvent::Chunk(out)) => res.is_ok(),
                                        };
                                        if !send_ok {
                                            return;
                                        }
                                        sent_any = true;
                                    }
                                }
                                Some(Err(e)) => {
                                    if cur_accepts_ranges
                                        && expected_total.is_none_or(|t| cursor < t)
                                        && resumes_left > 0
                                    {
                                        need_resume = true;
                                    } else {
                                        stream_err = Some(e.to_string());
                                    }
                                    break;
                                }
                                None => {
                                    let reached_planned_end =
                                        chunk_target_end.is_some_and(|end| cursor > end);
                                    let can_continue = expected_total
                                        .map_or(reached_planned_end, |t| cursor < t);
                                    if cur_accepts_ranges
                                        && can_continue
                                        && (reached_planned_end || resumes_left > 0)
                                    {
                                        need_resume = true;
                                    }
                                    break;
                                }
                            }
                        }

                        if !pending.is_empty() && !prod_cancel.is_cancelled() {
                            let out = Bytes::from(pending);
                            let send_ok = tokio::select! {
                                biased;
                                _ = prod_cancel.cancelled() => false,
                                res = comp_tx.send(CompressedStreamEvent::Chunk(out)) => res.is_ok(),
                            };
                            if !send_ok {
                                return;
                            }
                            sent_any = true;
                        }

                        if prod_cancel.is_cancelled() {
                            return;
                        }
                        if let Some(err_msg) = stream_err {
                            let _ = comp_tx
                                .send(CompressedStreamEvent::Error(std::io::Error::other(err_msg)))
                                .await;
                            return;
                        }
                        if !need_resume {
                            if let Some((k, cap)) = webm_head_cap.take() {
                                if !cap.is_empty() {
                                    let parsed = parse_webm_init_and_cues(&cap);
                                    if parsed.is_webm && !parsed.init_bytes.is_empty() {
                                        p_prod.webm_init_cache.set(k, parsed);
                                    }
                                }
                            }
                            return;
                        }

                        let was_planned_chunk = chunk_target_end.is_some_and(|end| cursor > end);
                        if was_planned_chunk {
                            let permit_ok = tokio::select! {
                                biased;
                                _ = prod_cancel.cancelled() => false,
                                res = comp_tx.reserve() => res.is_ok(),
                            };
                            if !permit_ok {
                                return;
                            }
                        } else {
                            resumes_left -= 1;
                            tokio::select! {
                                biased;
                                _ = prod_cancel.cancelled() => return,
                                _ = tokio::time::sleep(Duration::from_millis(180)) => {}
                            }
                        }
                        let mut next_chunk_end: Option<u64> = None;
                        let resume_range = if prod_chunked_ranges && cur_accepts_ranges {
                            let next_window: u64 = 512 * 1024;
                            let end = expected_total
                                .filter(|&t| t > cursor)
                                .map(|t| (cursor + next_window - 1).min(t - 1))
                                .unwrap_or(cursor + next_window - 1);
                            next_chunk_end = Some(end);
                            format!("bytes={cursor}-{end}")
                        } else {
                            format!("bytes={cursor}-")
                        };
                        let next_res = tokio::select! {
                            biased;
                            _ = prod_cancel.cancelled() => return,
                            res = p_prod.fetch_upstream_with_retry(&prod_active, Some(&resume_range)) => res,
                        };
                        let mut resp = match next_res {
                            Ok(r) => r,
                            Err(e) => {
                                let _ = comp_tx
                                    .send(CompressedStreamEvent::Error(std::io::Error::other(
                                        e.message,
                                    )))
                                    .await;
                                return;
                            }
                        };
                        if resp.status().as_u16() == 403 {
                            let refresh_res = tokio::select! {
                                biased;
                                _ = prod_cancel.cancelled() => return,
                                res = p_prod.refresh_after_403_opts(
                                    &prod_active,
                                    &mut prod_failed,
                                    &prod_pref_codec,
                                    &prod_fmt_pref,
                                    &prod_hint,
                                    false,
                                ) => res,
                            };
                            match refresh_res {
                                Ok(refreshed) if is_same_byte_stream(&prod_active, &refreshed) => {
                                    prod_active = refreshed;
                                    let retry_res = tokio::select! {
                                        biased;
                                        _ = prod_cancel.cancelled() => return,
                                        res = p_prod.fetch_upstream_with_retry(&prod_active, Some(&resume_range)) => res,
                                    };
                                    match retry_res {
                                        Ok(r) => resp = r,
                                        Err(e) => {
                                            let _ = comp_tx
                                                .send(CompressedStreamEvent::Error(
                                                    std::io::Error::other(e.message),
                                                ))
                                                .await;
                                            return;
                                        }
                                    }
                                }
                                Ok(refreshed) => {
                                    let _ = comp_tx
                                        .send(CompressedStreamEvent::SwitchSource(refreshed))
                                        .await;
                                    return;
                                }
                                Err(e) => {
                                    let _ = comp_tx
                                        .send(CompressedStreamEvent::Error(std::io::Error::other(
                                            e.message,
                                        )))
                                        .await;
                                    return;
                                }
                            }
                        }
                        if resp.status().as_u16() == 416 && was_planned_chunk && expected_total.is_none() {
                            if let Some((k, cap)) = webm_head_cap.take() {
                                if !cap.is_empty() {
                                    let parsed = parse_webm_init_and_cues(&cap);
                                    if parsed.is_webm && !parsed.init_bytes.is_empty() {
                                        p_prod.webm_init_cache.set(k, parsed);
                                    }
                                }
                            }
                            return;
                        }
                        if !resp.status().is_success() {
                            let _ = comp_tx
                                .send(CompressedStreamEvent::Error(std::io::Error::other(format!(
                                    "Upstream resume HTTP {}",
                                    resp.status()
                                ))))
                                .await;
                            return;
                        }
                        if expected_total.is_none() {
                            expected_total = resp
                                .headers()
                                .get(header::CONTENT_RANGE)
                                .and_then(|v| v.to_str().ok())
                                .and_then(parse_content_range_total);
                        }
                        cur_accepts_ranges = resp.status().as_u16() == 206
                            || resp
                                .headers()
                                .get(header::ACCEPT_RANGES)
                                .and_then(|v| v.to_str().ok())
                                .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
                        chunk_target_end = if resp.status().as_u16() == 206 {
                            next_chunk_end
                        } else {
                            None
                        };
                        cur_upstream = resp;
                    }
                });

                // Feeder task writes buffered compressed chunks to ffmpeg stdin and handles seamless SwitchSource
                let p_feed = self.clone();
                let feed_video_id = video_id.to_string();
                let ff_owned = ffmpeg_path.to_path_buf();
                let feed_pref_codec = preferred_codec.to_string();
                let feed_fmt_pref = format_pref.to_string();
                let feed_hint = hint.clone();
                let feed_cancelled = cancelled.clone();
                let feed_cancel_rx = cancel_rx.clone();
                let tx_feed = tx.clone();
                let mut feed_cancel = CancelSignal::combined(
                    Some(cancelled),
                    Some(cancel_rx),
                    Some((self.foreground_epoch_tx.subscribe(), fg_epoch)),
                );
                let init_prepend = webm_prepend_init;
                tokio::spawn(async move {
                    if let Some(init_hdr) = init_prepend {
                        let ok_hdr = tokio::select! {
                            biased;
                            _ = feed_cancel.cancelled() => false,
                            res = stdin.write_all(&init_hdr) => res.is_ok(),
                        };
                        if !ok_hdr {
                            return;
                        }
                    }
                    loop {
                        let ev = tokio::select! {
                            biased;
                            _ = feed_cancel.cancelled() => break,
                            item = comp_rx.recv() => item,
                        };
                        let Some(ev) = ev else {
                            break;
                        };
                        match ev {
                            CompressedStreamEvent::Chunk(chunk) => {
                                let write_ok = tokio::select! {
                                    biased;
                                    _ = feed_cancel.cancelled() => false,
                                    res = stdin.write_all(&chunk) => res.is_ok(),
                                };
                                if !write_ok {
                                    break;
                                }
                            }
                            CompressedStreamEvent::SwitchSource(refreshed) => {
                                drop(stdin);
                                let _ = initial_reader_handle.await;
                                if feed_cancel.is_cancelled()
                                    || feed_cancelled.load(Ordering::Acquire)
                                {
                                    return;
                                }
                                let resume_secs = seek_start_secs
                                    + (bytes_emitted.load(Ordering::Acquire) as f64
                                        / (8.0 * sample_rate as f64));
                                p_feed
                                    .stream_pcm_continuation(
                                        refreshed,
                                        &ff_owned,
                                        &feed_pref_codec,
                                        &feed_fmt_pref,
                                        &feed_hint,
                                        sample_rate,
                                        resume_secs,
                                        tx_feed,
                                        fg_epoch,
                                        feed_cancelled,
                                        feed_cancel_rx,
                                    )
                                    .await;
                                return;
                            }
                            CompressedStreamEvent::Error(e) => {
                                if !feed_cancel.is_cancelled() {
                                    p_feed.evict_track_resolution_caches(
                                        &feed_video_id,
                                        &feed_pref_codec,
                                        &feed_fmt_pref,
                                        None,
                                    );
                                    let _ = tx_feed.send(Err(e)).await;
                                }
                                break;
                            }
                        }
                    }
                });
            }
        }

        let first_chunk = match recv_first_live_chunk(&mut rx, &mut init_cancel, "Audio PCM").await {
            Ok(c) => c,
            Err(e) => {
                drop(cancel_guard);
                return Err(e);
            }
        };

        let pipeline_label = format!("pcm-stream-{}", sanitize_token(&active.ext, "audio"));
        let duration_header = if active.duration > 0 {
            active.duration as f64
        } else {
            webm_duration_secs.filter(|&d| d > 0.0).unwrap_or(0.0)
        };
        let mut headers = HeaderMap::new();
        set_pcm_response_headers(
            &mut headers,
            sample_rate,
            &pipeline_label,
            duration_header,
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
                &format!("{seek_start_secs:.3}"),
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

        Ok(self.build_live_stream_response(
            headers,
            Some(first_chunk),
            rx,
            cancel_guard,
            Some(StreamPacer::pcm(sample_rate)),
        ))
    }

    async fn stream_hls_live(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        ffmpeg_path: &Path,
        video_id: &str,
        seek_seconds: u64,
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

        let hls_list =
            fetch_hls_segments_list(&self.http, &hls, Some(&mut init_cancel), "Download superseded")
                .await?;
        if hls_list.seg_urls.is_empty() {
            return Err("HLS playlist empty".to_string());
        }

        let (start_idx, seg_start_secs) = compute_hls_seek_start(
            hls_list.seg_urls.len(),
            &hls_list.seg_durations,
            resolved.duration,
            seek_seconds as f64,
        );
        let seek_applied = seek_seconds > 0;
        let trim_secs = if seek_applied {
            (seek_seconds as f64 - seg_start_secs).max(0.0)
        } else {
            0.0
        };
        let applied_trim = if trim_secs > 0.05 { trim_secs } else { 0.0 };
        let seek_start_secs = if seek_applied {
            seg_start_secs + applied_trim
        } else {
            0.0
        };

        let mut feed_urls = Vec::with_capacity(
            hls_list.seg_urls.len().saturating_sub(start_idx)
                + usize::from(hls_list.is_fmp4 && hls_list.init_url.is_some()),
        );
        if hls_list.is_fmp4 {
            if let Some(init_u) = hls_list.init_url {
                feed_urls.push(init_u);
            }
        }
        feed_urls.extend(hls_list.seg_urls.into_iter().skip(start_idx));

        let in_fmt = if hls_list.is_fmp4 { "mp4" } else { "aac" };
        let sr_str;
        let trim_str = format!("{applied_trim:.3}");
        let (child, stdin_opt, stdout) = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => {
                sr_str = sample_rate.to_string();
                let mut out_args: Vec<&str> = Vec::with_capacity(9);
                if applied_trim > 0.0 {
                    out_args.push("-ss");
                    out_args.push(&trim_str);
                }
                out_args.extend_from_slice(&["-vn", "-f", "f32le", "-ac", "2", "-ar", &sr_str, "pipe:1"]);
                spawn_ffmpeg_pipe(ffmpeg_path, &["-f", in_fmt, "-i", "pipe:0"], &out_args, true)?
            }
            _ => {
                let mut out_args: Vec<&str> = Vec::with_capacity(13);
                if applied_trim > 0.0 {
                    out_args.push("-ss");
                    out_args.push(&trim_str);
                }
                out_args.extend_from_slice(&["-c:a", "copy"]);
                if !hls_list.is_fmp4 {
                    out_args.extend_from_slice(&["-bsf:a", "aac_adtstoasc"]);
                }
                out_args.extend_from_slice(&[
                    "-f",
                    "mp4",
                    "-movflags",
                    "frag_keyframe+empty_moov+default_base_moof",
                    "-frag_duration",
                    "1500000",
                    "pipe:1",
                ]);
                spawn_ffmpeg_pipe(ffmpeg_path, &["-f", in_fmt, "-i", "pipe:0"], &out_args, true)?
            }
        };
        let stdin = stdin_opt.ok_or_else(|| "ffmpeg stdin missing".to_string())?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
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
        spawn_ffmpeg_stdout_reader(child, stdout, tx.clone(), out_cancel, cancelled.clone(), None);

        let http_feed = self.http.clone();
        let hls_headers = hls.headers.clone();
        let fg_tx = self.foreground_epoch_tx.clone();
        let tx_feed = tx.clone();

        tokio::spawn(async move {
            drive_hls_segment_feed(
                http_feed,
                hls_headers,
                feed_urls,
                stdin,
                tx_feed,
                cancelled,
                cancel_rx,
                fg_tx,
                fg_epoch,
                notify,
                feed_progress_notify,
            )
            .await;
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
        set_custom_header(&mut headers, "x-mymuse-seekable", "1");
        set_custom_header(
            &mut headers,
            "x-mymuse-seek-applied",
            if seek_applied { "1" } else { "0" },
        );
        if seek_applied {
            set_custom_header(
                &mut headers,
                "x-mymuse-seek-start",
                &format!("{seek_start_secs:.3}"),
            );
        }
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

        let pacer = match live_mode {
            LiveStreamMode::Pcm { sample_rate } => Some(StreamPacer::pcm(sample_rate)),
            LiveStreamMode::Mse if resolved.duration > 1500 => Some(StreamPacer::long_mse()),
            _ => None,
        };

        Ok(self.build_live_stream_response(headers, Some(first_chunk), rx, cancel_guard, pacer))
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

        let hls_list =
            fetch_hls_segments_list(&self.http, hls, cancel.as_mut(), cancel_err).await?;
        let is_fmp4 = hls_list.is_fmp4;
        let mut seg_urls = Vec::with_capacity(
            hls_list.seg_urls.len() + usize::from(is_fmp4 && hls_list.init_url.is_some()),
        );
        if is_fmp4 {
            if let Some(init_u) = hls_list.init_url {
                seg_urls.push(init_u);
            }
        }
        seg_urls.extend(hls_list.seg_urls);
        if seg_urls.is_empty() {
            return Err("HLS playlist empty".to_string());
        }

        let total_segs = seg_urls.len();
        if is_bg_prefetch && total_segs > 240 {
            return Err("Skipped long HLS prefetch".to_string());
        }

        let stamp = now_ms();
        let seq = self.temp_seq.fetch_add(1, Ordering::Relaxed);
        let raw_ext = if is_fmp4 { "raw.m4a" } else { "raw.aac" };
        let raw_tmp = PathBuf::from(format!("{}.{stamp}.{seq}.{raw_ext}", final_path.display()));
        let part_m4a = PathBuf::from(format!("{}.{stamp}.{seq}.part.m4a", final_path.display()));

        let write_res: Result<(), String> = async {
            let mut raw_file = tokio::fs::File::create(&raw_tmp)
                .await
                .map_err(|e| format!("raw.aac create: {e}"))?;

            const MAX_LOOKAHEAD_SEGS: usize = 6;
            let seg_urls = Arc::new(seg_urls);
            let ready_map: Arc<Mutex<HashMap<usize, Bytes>>> = Arc::new(Mutex::new(HashMap::new()));
            let cursor = Arc::new(AtomicUsize::new(0));
            let next_write_atomic = Arc::new(AtomicUsize::new(0));
            let worker_wake = Arc::new(tokio::sync::Notify::new());
            let write_wake = Arc::new(tokio::sync::Notify::new());
            let fetch_err: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
            let (batch_cancel_tx, _) = watch::channel(false);
            let cancel_epoch = cancel.as_ref().and_then(|c| c.epoch_rx.clone());
            let cancel_flag = cancel.as_ref().and_then(|c| c.flag.clone());

            // Keep background prefetch gentle (2 workers) and stream straight to disk (~1 MB RAM).
            let max_workers = if is_bg_prefetch { 2 } else { 4 };
            let concurrency = total_segs.min(max_workers);
            let mut workers = Vec::with_capacity(concurrency);

            for _ in 0..concurrency {
                let http = self.http.clone();
                let headers = hls.headers.clone();
                let urls = seg_urls.clone();
                let rm = ready_map.clone();
                let cur = cursor.clone();
                let nw = next_write_atomic.clone();
                let w_wake = worker_wake.clone();
                let r_wake = write_wake.clone();
                let fe = fetch_err.clone();
                let mut worker_cancel = CancelSignal::combined(
                    cancel_flag.clone(),
                    Some(batch_cancel_tx.subscribe()),
                    cancel_epoch.clone(),
                );
                let worker_cancel_err = cancel_err;
                workers.push(tokio::spawn(async move {
                    loop {
                        if worker_cancel.is_cancelled()
                            || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                        {
                            break;
                        }
                        let idx = cur.fetch_add(1, Ordering::Relaxed);
                        if idx >= urls.len() {
                            break;
                        }
                        loop {
                            let notified = r_wake.notified();
                            if idx < nw.load(Ordering::Acquire).saturating_add(MAX_LOOKAHEAD_SEGS) {
                                break;
                            }
                            if worker_cancel.is_cancelled()
                                || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                            {
                                return;
                            }
                            tokio::select! {
                                biased;
                                _ = worker_cancel.cancelled() => return,
                                _ = notified => {}
                            }
                        }
                        match fetch_segment_with_retry(
                            &http,
                            &urls[idx],
                            &headers,
                            Some(&mut worker_cancel),
                        )
                        .await
                        {
                            Ok(data) => {
                                rm.lock().await.insert(idx, data);
                                w_wake.notify_one();
                            }
                            Err(e) => {
                                let msg = if worker_cancel.is_cancelled() {
                                    worker_cancel_err.to_string()
                                } else {
                                    e
                                };
                                let mut g = fe.lock().unwrap_or_else(|err| err.into_inner());
                                if g.is_none() {
                                    *g = Some(msg);
                                }
                                w_wake.notify_one();
                                break;
                            }
                        }
                    }
                }));
            }

            let mut next_write = 0usize;
            let mut stream_err: Option<String> = None;
            while next_write < total_segs {
                if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                    stream_err = Some(cancel_err.to_string());
                    break;
                }
                let notified = worker_wake.notified();
                if let Some(chunk) = ready_map.lock().await.remove(&next_write) {
                    if let Err(e) = raw_file.write_all(&chunk).await {
                        stream_err = Some(format!("raw.aac write: {e}"));
                        break;
                    }
                    next_write += 1;
                    next_write_atomic.store(next_write, Ordering::Release);
                    write_wake.notify_waiters();
                    continue;
                }
                if let Some(e) = fetch_err.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    stream_err = Some(e);
                    break;
                }
                if let Some(ref mut sig) = cancel {
                    tokio::select! {
                        biased;
                        _ = sig.cancelled() => {
                            stream_err = Some(cancel_err.to_string());
                            break;
                        }
                        _ = notified => {}
                    }
                } else {
                    notified.await;
                }
            }

            let _ = batch_cancel_tx.send_replace(true);
            write_wake.notify_waiters();
            for w in workers {
                let _ = w.await;
            }
            if let Some(e) = stream_err {
                return Err(e);
            }
            if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err(cancel_err.to_string());
            }
            raw_file
                .flush()
                .await
                .map_err(|e| format!("raw.aac flush: {e}"))?;
            drop(raw_file);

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
            self.download_parallel_to_file(
                resolved,
                preferred_codec,
                format_pref,
                hint,
                &raw_part,
                cancel.clone(),
            )
            .await?;
            if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                return Err("Download superseded".to_string());
            }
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

    async fn download_parallel_to_file(
        self: &Arc<Self>,
        resolved: &ResolvedAudio,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        dest_path: &Path,
        mut cancel: Option<CancelSignal>,
    ) -> Result<(), String> {
        const CONCURRENCY: usize = 4;
        const MAX_LOOKAHEAD_CHUNKS: usize = 6;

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
                let mut out_file = tokio::fs::File::create(dest_path)
                    .await
                    .map_err(|e| format!("M4A temp create: {e}"))?;
                use futures::StreamExt;
                let mut bs = res.bytes_stream();
                loop {
                    let next_chunk = if let Some(sig) = cancel.as_mut() {
                        tokio::select! {
                            biased;
                            _ = sig.cancelled() => return Err("Download superseded".to_string()),
                            c = bs.next() => c,
                        }
                    } else {
                        bs.next().await
                    };
                    let Some(chunk_res) = next_chunk else {
                        break;
                    };
                    let chunk = chunk_res.map_err(|e| format!("Stream read: {e}"))?;
                    out_file
                        .write_all(&chunk)
                        .await
                        .map_err(|e| format!("M4A temp write: {e}"))?;
                }
                out_file
                    .flush()
                    .await
                    .map_err(|e| format!("M4A temp flush: {e}"))?;
                return Ok(());
            }

            let mut out_file = tokio::fs::File::create(dest_path)
                .await
                .map_err(|e| format!("M4A temp create: {e}"))?;
            let chunk_size = (total_size / CONCURRENCY as u64).clamp(256 * 1024, 512 * 1024);
            let mut chunks = Vec::new();
            let mut start = 0u64;
            while start < total_size {
                let end = (start + chunk_size - 1).min(total_size - 1);
                chunks.push((start, end));
                start += chunk_size;
            }

            let num_chunks = chunks.len();
            let ready_map: Arc<Mutex<HashMap<usize, Bytes>>> = Arc::new(Mutex::new(HashMap::new()));
            let shared_chunks = Arc::new(chunks);
            let cursor = Arc::new(AtomicUsize::new(0));
            let next_write_atomic = Arc::new(AtomicUsize::new(0));
            let worker_wake = Arc::new(tokio::sync::Notify::new());
            let write_wake = Arc::new(tokio::sync::Notify::new());
            let fetch_err: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
            let saw_403 = Arc::new(AtomicBool::new(false));
            let (cancel_tx, _) = watch::channel(false);
            let workers_n = num_chunks.min(CONCURRENCY);
            let parent_epoch = cancel.as_ref().and_then(|c| c.epoch_rx.clone());
            let parent_flag = cancel.as_ref().and_then(|c| c.flag.clone());

            let mut workers = Vec::with_capacity(workers_n);
            for _ in 0..workers_n {
                let http = self.http.clone();
                let url = current.url.clone();
                let headers = current.headers.clone();
                let rm = ready_map.clone();
                let sc = shared_chunks.clone();
                let cur = cursor.clone();
                let nw = next_write_atomic.clone();
                let w_wake = worker_wake.clone();
                let r_wake = write_wake.clone();
                let fe = fetch_err.clone();
                let flag_403 = saw_403.clone();
                let c_tx = cancel_tx.clone();
                let mut worker_cancel = CancelSignal::combined(
                    parent_flag.clone(),
                    Some(cancel_tx.subscribe()),
                    parent_epoch.clone(),
                );

                workers.push(tokio::spawn(async move {
                    loop {
                        if flag_403.load(Ordering::Acquire)
                            || worker_cancel.is_cancelled()
                            || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                        {
                            break;
                        }
                        let idx = cur.fetch_add(1, Ordering::Relaxed);
                        if idx >= sc.len() {
                            break;
                        }
                        loop {
                            let notified = r_wake.notified();
                            if idx < nw.load(Ordering::Acquire).saturating_add(MAX_LOOKAHEAD_CHUNKS) {
                                break;
                            }
                            if flag_403.load(Ordering::Acquire)
                                || worker_cancel.is_cancelled()
                                || fe.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                            {
                                return;
                            }
                            tokio::select! {
                                biased;
                                _ = worker_cancel.cancelled() => return,
                                _ = notified => {}
                            }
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
                                rm.lock().await.insert(idx, bytes);
                                w_wake.notify_one();
                            }
                            Ok(ChunkFetchOutcome::Forbidden) => {
                                flag_403.store(true, Ordering::Release);
                                let _ = c_tx.send_replace(true);
                                let mut g = fe.lock().unwrap_or_else(|err| err.into_inner());
                                if g.is_none() {
                                    *g = Some("Upstream HTTP 403".to_string());
                                }
                                w_wake.notify_one();
                                break;
                            }
                            Ok(ChunkFetchOutcome::Eof) => {
                                let mut g = fe.lock().unwrap_or_else(|err| err.into_inner());
                                if g.is_none() {
                                    *g = Some("Unexpected empty range chunk".to_string());
                                }
                                w_wake.notify_one();
                                break;
                            }
                            Err(e) => {
                                let msg = if flag_403.load(Ordering::Acquire) {
                                    "Upstream HTTP 403".to_string()
                                } else {
                                    e
                                };
                                let mut g = fe.lock().unwrap_or_else(|err| err.into_inner());
                                if g.is_none() {
                                    *g = Some(msg);
                                }
                                w_wake.notify_one();
                                break;
                            }
                        }
                    }
                }));
            }

            let mut next_write = 0usize;
            let mut batch_err: Option<String> = None;
            while next_write < num_chunks {
                if saw_403.load(Ordering::Acquire) {
                    batch_err = Some("Upstream HTTP 403".to_string());
                    break;
                }
                if cancel.as_ref().is_some_and(CancelSignal::is_cancelled) {
                    batch_err = Some("Download superseded".to_string());
                    break;
                }
                let notified = worker_wake.notified();
                if let Some(chunk) = ready_map.lock().await.remove(&next_write) {
                    if let Err(e) = out_file.write_all(&chunk).await {
                        batch_err = Some(format!("M4A temp write: {e}"));
                        break;
                    }
                    next_write += 1;
                    next_write_atomic.store(next_write, Ordering::Release);
                    write_wake.notify_waiters();
                    continue;
                }
                if let Some(e) = fetch_err.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    batch_err = Some(e);
                    break;
                }
                if let Some(ref mut sig) = cancel {
                    tokio::select! {
                        biased;
                        _ = sig.cancelled() => {
                            batch_err = Some("Download superseded".to_string());
                            break;
                        }
                        _ = notified => {}
                    }
                } else {
                    notified.await;
                }
            }

            let _ = cancel_tx.send_replace(true);
            write_wake.notify_waiters();
            for w in workers {
                let _ = w.await;
            }

            if let Some(err) = batch_err {
                drop(out_file);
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

            out_file
                .flush()
                .await
                .map_err(|e| format!("M4A temp flush: {e}"))?;
            return Ok(());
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
                        let commit_wake = Arc::new(tokio::sync::Notify::new());
                        let commit_lock = Arc::new(Mutex::new(()));
                        let shared_file = Arc::new(Mutex::new(file));
                        let shared_ranges = Arc::new(ranges);
                        // Keep worker & lookahead counts gentle so background/progressive cache never spikes CPU/RAM
                        let max_workers = if st.is_bg_prefetch { 2 } else { 3 };
                        let max_lookahead: usize = if st.is_bg_prefetch { 2 } else { 4 };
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
                            let cw = commit_wake.clone();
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
                                    loop {
                                        let notified = cw.notified();
                                        if idx < ntc.load(Ordering::Acquire).saturating_add(max_lookahead) {
                                            break;
                                        }
                                        if st_ref.abort_flag.load(Ordering::Acquire)
                                            || p_ref.is_progressive_abandoned(&st_ref)
                                        {
                                            st_ref.trigger_abort();
                                            return Err("Download superseded".to_string());
                                        }
                                        tokio::select! {
                                            biased;
                                            _ = worker_cancel.cancelled() => return Err("Download superseded".to_string()),
                                            _ = notified => {}
                                        }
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
                                    let mut committed_any = false;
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
                                        ntc.fetch_add(1, Ordering::Release);
                                        committed_any = true;
                                    }
                                    if committed_any {
                                        cw.notify_waiters();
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
            // Never contend with active foreground playback extraction, teeing, seeking, or switching
            if self.is_foreground_busy() {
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
                if pipeline.is_foreground_busy() {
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
                        let cache_path =
                            pipeline.audio_disk_cache.file_path(&resolved.cache_filename);
                        let tee_active = pipeline
                            .active_live_tees
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(&cache_path);
                        let skip_long_prefetch = resolved.duration > 1500
                            || resolved.total_size > PROGRESSIVE_CACHE_THRESHOLD_BYTES;
                        if item.mode == PrefetchMode::Full
                            && !tee_active
                            && !skip_long_prefetch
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
        let mut temp_guard = TempPartCleanupGuard {
            path: Some(temp_path.clone()),
        };
        let mut active = resolved.clone();
        let mut failed_clients: Vec<String> = Vec::new();
        let mut file = tokio::fs::File::create(&temp_path)
            .await
            .map_err(|e| StreamError::internal(format!("Create temp audio: {e}")))?;

        let mut written: u64 = 0;
        let mut expected_total: Option<u64> = (active.total_size > 0).then_some(active.total_size);
        let mut accepts_ranges = true;

        for attempt in 0..=4 {
            let range_hdr = if written > 0 && accepts_ranges {
                Some(format!("bytes={written}-"))
            } else {
                None
            };
            let mut upstream = self
                .fetch_upstream_with_retry(&active, range_hdr.as_deref())
                .await?;
            for _ in 0..2 {
                if upstream.status().as_u16() != 403 {
                    break;
                }
                active = self
                    .refresh_after_403(&active, &mut failed_clients, "opus", "auto", hint)
                    .await?;
                upstream = self
                    .fetch_upstream_with_retry(&active, range_hdr.as_deref())
                    .await?;
            }
            if !upstream.status().is_success() {
                return Err(StreamError::internal(format!(
                    "Failed to fetch source audio (HTTP {})",
                    upstream.status()
                )));
            }
            if written > 0 && upstream.status().as_u16() == 200 {
                // Server ignored Range header and sent from byte 0; rewind file to rewrite cleanly.
                file.seek(std::io::SeekFrom::Start(0))
                    .await
                    .map_err(|e| StreamError::internal(format!("Temp audio rewind: {e}")))?;
                file.set_len(0)
                    .await
                    .map_err(|e| StreamError::internal(format!("Temp audio truncate: {e}")))?;
                written = 0;
                accepts_ranges = false;
            }
            if expected_total.is_none() {
                expected_total = upstream
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range_total)
                    .or_else(|| {
                        (upstream.status().as_u16() == 200)
                            .then(|| {
                                upstream
                                    .headers()
                                    .get(header::CONTENT_LENGTH)
                                    .and_then(|v| v.to_str().ok())
                                    .and_then(|s| s.trim().parse::<u64>().ok())
                            })
                            .flatten()
                    })
                    .or_else(|| (active.total_size > 0).then_some(active.total_size));
            }
            if upstream.status().as_u16() != 206 {
                accepts_ranges = upstream
                    .headers()
                    .get(header::ACCEPT_RANGES)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
            }

            let mut bs = upstream.bytes_stream();
            use futures::StreamExt;
            let mut stream_broken: Option<String> = None;
            while let Some(chunk_res) = bs.next().await {
                match chunk_res {
                    Ok(chunk) => {
                        file.write_all(&chunk)
                            .await
                            .map_err(|e| StreamError::internal(format!("Temp audio write: {e}")))?;
                        written = written.saturating_add(chunk.len() as u64);
                    }
                    Err(e) => {
                        stream_broken = Some(format!("Source audio read: {e}"));
                        break;
                    }
                }
            }
            let incomplete = expected_total.is_some_and(|tot| written < tot);
            if stream_broken.is_none() && !incomplete {
                break;
            }
            if attempt >= 4 || !accepts_ranges || written == 0 {
                return Err(StreamError::internal(
                    stream_broken.unwrap_or_else(|| "Source audio truncated".to_string()),
                ));
            }
        }
        file.flush()
            .await
            .map_err(|e| StreamError::internal(format!("Temp audio flush: {e}")))?;
        let _ = temp_guard.disarm();

        Ok((temp_path, active, true))
    }

    fn is_foreground_busy(&self) -> bool {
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
        let tees_busy = !self
            .active_live_tees
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        let fetches_busy = self.active_foreground_fetches.load(Ordering::Acquire) > 0;
        let in_cooldown = now_ms() < self.foreground_cooldown_until_ms.load(Ordering::Acquire);
        resolves_busy || downloads_busy || tees_busy || fetches_busy || in_cooldown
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
            if guard.len() > 256 {
                guard.clear();
            }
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
    cmd.args(["-hide_banner", "-loglevel", "error", "-threads", "1", "-filter_threads", "1"])
        .args(input_args)
        .args(["-threads", "1"])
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
    bytes_emitted: Option<Arc<AtomicU64>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // First read uses 16KB for instant time-to-first-byte; subsequent reads use 64KB
        // zero-copy BytesMut slices to halve async wakeups, HTTP chunk overhead, and JS transfers.
        let mut first = true;
        let mut buf = BytesMut::with_capacity(16 * 1024);
        loop {
            if out_cancel.is_cancelled() {
                break;
            }
            let target_cap = if first { 16 * 1024 } else { 64 * 1024 };
            if buf.capacity() < target_cap {
                buf.reserve(target_cap - buf.len());
            }
            let read_res = tokio::select! {
                biased;
                _ = out_cancel.cancelled() => break,
                res = stdout.read_buf(&mut buf) => res,
            };
            match read_res {
                Ok(0) => break,
                Ok(n) => {
                    first = false;
                    let chunk = buf.split().freeze();
                    let send_ok = tokio::select! {
                        biased;
                        _ = out_cancel.cancelled() => false,
                        res = tx.send(Ok(chunk)) => res.is_ok(),
                    };
                    if !send_ok {
                        cancelled_flag.store(true, Ordering::Release);
                        break;
                    }
                    if let Some(ref counter) = bytes_emitted {
                        counter.fetch_add(n as u64, Ordering::Release);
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
    })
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
                    // Bound bounded-range chunk transfers so throttled CDN sockets fail fast and retry/switch instead of hanging for minutes.
                    let body_fut = async {
                        if range_header.is_some() {
                            timeout(Duration::from_secs(15), res.bytes())
                                .await
                                .map_err(|_| "Range chunk body timed out".to_string())?
                                .map_err(|e| format!("Range bytes: {e}"))
                        } else {
                            res.bytes().await.map_err(|e| format!("Range bytes: {e}"))
                        }
                    };
                    let bytes_res = if let Some(sig) = cancel.as_deref_mut() {
                        tokio::select! {
                            biased;
                            _ = sig.cancelled() => return Err("Download superseded".to_string()),
                            res = body_fut => res,
                        }
                    } else {
                        body_fut.await
                    };
                    match bytes_res {
                        Ok(b) => {
                            return Ok(ChunkFetchOutcome::Bytes {
                                data: b,
                                total_size,
                            });
                        }
                        Err(e) => last_err = e,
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
                byte_size: ref_size,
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

fn lookup_sidx_seek_window(
    segments: &[SidxSegment],
    target_secs: u64,
    default_probe_bytes: u64,
) -> Option<(u64, f64, u64)> {
    if segments.is_empty() {
        return None;
    }
    let target = target_secs as f64;
    let idx = segments.partition_point(|seg| seg.start_secs <= target);
    let chosen = if idx == 0 { 0 } else { idx - 1 };
    let seg = &segments[chosen];
    let mut need_bytes = if seg.byte_size > 0 {
        seg.byte_size
    } else {
        default_probe_bytes
    };
    if let Some(next_seg) = segments.get(chosen + 1) {
        if next_seg.start_secs - target < 2.0 {
            let next_sz = if next_seg.byte_size > 0 {
                next_seg.byte_size
            } else {
                128 * 1024
            };
            need_bytes = need_bytes.saturating_add(next_sz);
        }
    }
    let window = need_bytes.clamp(128 * 1024, 512 * 1024);
    Some((seg.byte_offset, seg.start_secs, window))
}

fn read_ebml_id(data: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos + len > data.len() {
        return None;
    }
    let mut id = 0u32;
    for i in 0..len {
        id = (id << 8) | data[pos + i] as u32;
    }
    Some((id, len))
}

fn read_ebml_size(data: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let first = *data.get(pos)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + len > data.len() {
        return None;
    }
    let mask = (1u64 << (8 - len)) - 1;
    let mut val = (first as u64) & mask;
    for i in 1..len {
        val = (val << 8) | data[pos + i] as u64;
    }
    let unknown_sentinel = (1u64 << (7 * len)) - 1;
    if val == unknown_sentinel {
        Some((None, len))
    } else {
        Some((Some(val), len))
    }
}

fn read_be_uint(b: &[u8]) -> u64 {
    let mut v = 0u64;
    for &byte in b {
        v = (v << 8) | byte as u64;
    }
    v
}

fn read_ebml_float(b: &[u8]) -> Option<f64> {
    if b.len() == 4 {
        Some(f32::from_be_bytes(b.try_into().ok()?) as f64)
    } else if b.len() == 8 {
        Some(f64::from_be_bytes(b.try_into().ok()?))
    } else {
        None
    }
}

fn parse_webm_cues_block(
    cues_elem: &[u8],
    seg_payload_offset: u64,
    timecode_scale_ns: u64,
) -> Vec<WebmCuePoint> {
    let Some((id, id_len)) = read_ebml_id(cues_elem, 0) else {
        return Vec::new();
    };
    if id != 0x1C53BB6B {
        return Vec::new();
    }
    let Some((sz_opt, sz_len)) = read_ebml_size(cues_elem, id_len) else {
        return Vec::new();
    };
    let body_start = id_len + sz_len;
    let body_end = sz_opt
        .map(|s| body_start.saturating_add(s as usize).min(cues_elem.len()))
        .unwrap_or(cues_elem.len());

    let mut cues = Vec::new();
    let mut qp = body_start;
    while qp < body_end {
        let Some((qid, qil)) = read_ebml_id(cues_elem, qp) else {
            break;
        };
        let Some((qsz_opt, qsl)) = read_ebml_size(cues_elem, qp + qil) else {
            break;
        };
        let Some(qsz) = qsz_opt else {
            break;
        };
        let qpay = qp + qil + qsl;
        let qend = qpay.saturating_add(qsz as usize);
        if qend > body_end {
            break;
        }
        if qid == 0xBB {
            let mut pt_time = None;
            let mut pt_pos = None;
            let mut pp = qpay;
            while pp < qend {
                let Some((pid, pil)) = read_ebml_id(cues_elem, pp) else {
                    break;
                };
                let Some((psz_opt, psl)) = read_ebml_size(cues_elem, pp + pil) else {
                    break;
                };
                let Some(psz) = psz_opt else {
                    break;
                };
                let ppay = pp + pil + psl;
                let pend = ppay.saturating_add(psz as usize);
                if pend > qend {
                    break;
                }
                if pid == 0xB3 {
                    pt_time = Some(read_be_uint(&cues_elem[ppay..pend]));
                } else if pid == 0xB7 {
                    let mut tp = ppay;
                    while tp < pend {
                        let Some((tid, til)) = read_ebml_id(cues_elem, tp) else {
                            break;
                        };
                        let Some((tsz_opt, tsl)) = read_ebml_size(cues_elem, tp + til) else {
                            break;
                        };
                        let Some(tsz) = tsz_opt else {
                            break;
                        };
                        let tpay = tp + til + tsl;
                        let tend = tpay.saturating_add(tsz as usize);
                        if tend > pend {
                            break;
                        }
                        if tid == 0xF1 {
                            pt_pos = Some(read_be_uint(&cues_elem[tpay..tend]));
                        }
                        tp = tend;
                    }
                }
                pp = pend;
            }
            if let (Some(ts), Some(cl_off)) = (pt_time, pt_pos) {
                let start_secs = (ts as f64) * (timecode_scale_ns as f64) / 1_000_000_000.0;
                cues.push(WebmCuePoint {
                    byte_offset: seg_payload_offset.saturating_add(cl_off),
                    start_secs,
                });
            }
        }
        qp = qend;
    }
    cues
}

/// Parses WebM EBML + Segment header (`Info` + `Tracks`) and `Cues` seek index.
fn parse_webm_init_and_cues(data: &[u8]) -> WebmInitIndex {
    let mut init_buf = Vec::new();
    let mut is_webm = false;
    let mut has_cues = false;
    let mut cues_file_offset: Option<u64> = None;
    let mut cues_end_offset = 0u64;
    let mut seg_payload_offset = 0u64;
    let mut timecode_scale_ns = 1_000_000u64;
    let mut raw_duration: Option<f64> = None;
    let mut cues = Vec::new();

    let mut pos = 0usize;
    while pos < data.len() {
        let Some((id, id_len)) = read_ebml_id(data, pos) else {
            break;
        };
        let Some((sz_opt, sz_len)) = read_ebml_size(data, pos + id_len) else {
            break;
        };
        let payload_pos = pos + id_len + sz_len;
        if id == 0x1A45DFA3 {
            let Some(sz) = sz_opt else {
                break;
            };
            let end = payload_pos.saturating_add(sz as usize);
            if end > data.len() {
                break;
            }
            init_buf.extend_from_slice(&data[pos..end]);
            pos = end;
            continue;
        }
        if id != 0x18538067 {
            break;
        }

        is_webm = !init_buf.is_empty();
        seg_payload_offset = payload_pos as u64;
        // Write Segment ID + unknown 8-byte size so `ffmpeg` accepts any seeked Cluster offset cleanly.
        init_buf.extend_from_slice(&data[pos..pos + id_len]);
        init_buf.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        let seg_end = sz_opt
            .map(|s| (payload_pos as u64).saturating_add(s).min(data.len() as u64) as usize)
            .unwrap_or(data.len());
        let mut cpos = payload_pos;
        while cpos < seg_end {
            let Some((cid, cil)) = read_ebml_id(data, cpos) else {
                break;
            };
            let Some((csz_opt, csl)) = read_ebml_size(data, cpos + cil) else {
                break;
            };
            let cpay = cpos + cil + csl;
            if cid == 0x1F43B675 {
                break;
            }
            let Some(csz) = csz_opt else {
                break;
            };
            let cend_u64 = (cpay as u64).saturating_add(csz);
            if cid == 0x1C53BB6B {
                has_cues = true;
                cues_file_offset = Some(cpos as u64);
                cues_end_offset = cend_u64;
                if cend_u64 <= seg_end as u64 {
                    cues = parse_webm_cues_block(
                        &data[cpos..cend_u64 as usize],
                        seg_payload_offset,
                        timecode_scale_ns,
                    );
                } else {
                    break;
                }
                cpos = cend_u64 as usize;
                continue;
            }
            if cend_u64 > seg_end as u64 {
                break;
            }
            let cend = cend_u64 as usize;
            if cid == 0x114D9B74 {
                // SeekHead: locate Cues even if placed at the tail of the WebM file
                let mut sp = cpay;
                while sp < cend {
                    let Some((sid, sil)) = read_ebml_id(data, sp) else {
                        break;
                    };
                    let Some((ssz_opt, ssl)) = read_ebml_size(data, sp + sil) else {
                        break;
                    };
                    let Some(ssz) = ssz_opt else {
                        break;
                    };
                    let spay = sp + sil + ssl;
                    let send = spay.saturating_add(ssz as usize);
                    if send > cend {
                        break;
                    }
                    if sid == 0x4DBB {
                        let mut seek_id = None;
                        let mut seek_pos = None;
                        let mut ep = spay;
                        while ep < send {
                            let Some((eid, eil)) = read_ebml_id(data, ep) else {
                                break;
                            };
                            let Some((esz_opt, esl)) = read_ebml_size(data, ep + eil) else {
                                break;
                            };
                            let Some(esz) = esz_opt else {
                                break;
                            };
                            let epay = ep + eil + esl;
                            let eend = epay.saturating_add(esz as usize);
                            if eend > send {
                                break;
                            }
                            if eid == 0x53AB {
                                seek_id = Some(read_be_uint(&data[epay..eend]));
                            } else if eid == 0x53AC {
                                seek_pos = Some(read_be_uint(&data[epay..eend]));
                            }
                            ep = eend;
                        }
                        if seek_id == Some(0x1C53BB6B) {
                            if let Some(rel_off) = seek_pos {
                                has_cues = true;
                                if cues_file_offset.is_none() {
                                    cues_file_offset = Some(seg_payload_offset.saturating_add(rel_off));
                                }
                            }
                        }
                    }
                    sp = send;
                }
            } else if cid == 0x1549A966 {
                let mut ip = cpay;
                while ip < cend {
                    let Some((iid, iil)) = read_ebml_id(data, ip) else {
                        break;
                    };
                    let Some((isz_opt, isl)) = read_ebml_size(data, ip + iil) else {
                        break;
                    };
                    let Some(isz) = isz_opt else {
                        break;
                    };
                    let ipay = ip + iil + isl;
                    let iend = ipay.saturating_add(isz as usize);
                    if iend > cend {
                        break;
                    }
                    if iid == 0x2AD7B1 {
                        let ts = read_be_uint(&data[ipay..iend]);
                        if ts > 0 {
                            timecode_scale_ns = ts;
                        }
                    } else if iid == 0x4489 {
                        raw_duration = read_ebml_float(&data[ipay..iend]);
                    }
                    ip = iend;
                }
                init_buf.extend_from_slice(&data[cpos..cend]);
            } else if cid == 0x1654AE6B {
                init_buf.extend_from_slice(&data[cpos..cend]);
            }
            cpos = cend;
        }
        break;
    }

    let duration_secs = raw_duration
        .map(|d| d * (timecode_scale_ns as f64) / 1_000_000_000.0)
        .unwrap_or(0.0);

    WebmInitIndex {
        init_bytes: Bytes::from(init_buf),
        duration_secs,
        is_webm,
        has_cues,
        cues_file_offset,
        cues_end_offset,
        seg_payload_offset,
        timecode_scale_ns,
        cues,
    }
}

fn lookup_webm_cue_seek(cues: &[WebmCuePoint], target_secs: u64) -> Option<(u64, f64)> {
    if cues.is_empty() {
        return None;
    }
    let target = target_secs as f64;
    let idx = cues.partition_point(|c| c.start_secs <= target);
    let chosen = if let Some(next_cue) = cues.get(idx) {
        if next_cue.start_secs <= target + 0.35 {
            idx
        } else {
            idx.saturating_sub(1)
        }
    } else {
        cues.len() - 1
    };
    let cue = &cues[chosen];
    Some((cue.byte_offset, cue.start_secs))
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
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-threads", "1", "-i"])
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
    mime_type.contains("webm") || mime_type.contains("ogg")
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

struct HlsSegmentList {
    init_url: Option<String>,
    seg_urls: Vec<String>,
    seg_durations: Vec<f64>,
    is_fmp4: bool,
}

fn compute_hls_seek_start(
    seg_count: usize,
    seg_durations: &[f64],
    track_duration_secs: u64,
    seek_secs: f64,
) -> (usize, f64) {
    if seg_count == 0 || seek_secs <= 0.0 {
        return (0, 0.0);
    }
    if seg_durations.len() == seg_count && seg_durations.iter().any(|&d| d > 0.0) {
        let fallback_dur = if track_duration_secs > 0 {
            track_duration_secs as f64 / seg_count as f64
        } else {
            5.0
        };
        let mut last_start = 0.0f64;
        let mut cum = 0.0f64;
        for (i, &raw_d) in seg_durations.iter().enumerate() {
            let d = if raw_d > 0.0 { raw_d } else { fallback_dur };
            if cum + d > seek_secs {
                return (i, cum);
            }
            last_start = cum;
            cum += d;
        }
        return (seg_count - 1, last_start);
    }
    if track_duration_secs > 0 {
        let avg = track_duration_secs as f64 / seg_count as f64;
        if avg > 0.0 {
            let idx = ((seek_secs / avg).floor() as usize).min(seg_count.saturating_sub(1));
            return (idx, idx as f64 * avg);
        }
    }
    (0, 0.0)
}

fn build_ffmpeg_http_input_args(
    seek_str: Option<&str>,
    in_fmt: &str,
    url: &str,
    headers: &HashMap<String, String>,
) -> Vec<String> {
    let mut args = Vec::with_capacity(12);
    if let Some((_, ua)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
        if !ua.trim().is_empty() {
            args.push("-user_agent".to_string());
            args.push(ua.clone());
        }
    }
    let extra_hdrs: String = headers
        .iter()
        .filter(|(k, v)| !k.eq_ignore_ascii_case("user-agent") && !v.trim().is_empty())
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    if !extra_hdrs.is_empty() {
        args.push("-headers".to_string());
        args.push(extra_hdrs);
    }
    if let Some(ss) = seek_str {
        args.push("-ss".to_string());
        args.push(ss.to_string());
    }
    args.extend([
        "-multiple_requests".to_string(),
        "1".to_string(),
        "-seekable".to_string(),
        "1".to_string(),
        "-reconnect".to_string(),
        "1".to_string(),
        "-reconnect_streamed".to_string(),
        "1".to_string(),
        "-f".to_string(),
        in_fmt.to_string(),
        "-i".to_string(),
        url.to_string(),
    ]);
    args
}

#[allow(clippy::too_many_arguments)]
async fn drive_hls_segment_feed(
    http: Client,
    hls_headers: HashMap<String, String>,
    feed_urls: Vec<String>,
    mut stdin: tokio::process::ChildStdin,
    tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
    cancelled: Arc<AtomicBool>,
    cancel_rx: watch::Receiver<bool>,
    fg_epoch_tx: watch::Sender<u64>,
    fg_epoch: u64,
    notify: Arc<tokio::sync::Notify>,
    feed_prog: Arc<tokio::sync::Notify>,
) {
    const MAX_LOOKAHEAD_SEGS: usize = 8;
    let total_segs = feed_urls.len();
    let seg_urls = Arc::new(feed_urls);
    let ready_map: Arc<Mutex<HashMap<usize, Bytes>>> = Arc::new(Mutex::new(HashMap::new()));
    let next_fetch = Arc::new(AtomicUsize::new(0));
    let next_feed_atomic = Arc::new(AtomicUsize::new(0));
    let fetch_err: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
    let workers_n = total_segs.min(3);

    let mut workers = Vec::with_capacity(workers_n);
    for _ in 0..workers_n {
        let http_w = http.clone();
        let hdrs = hls_headers.clone();
        let urls = seg_urls.clone();
        let rm = ready_map.clone();
        let nf = next_fetch.clone();
        let nfeed = next_feed_atomic.clone();
        let ntf = notify.clone();
        let fp = feed_prog.clone();
        let fe = fetch_err.clone();
        let mut worker_cancel = CancelSignal::combined(
            Some(cancelled.clone()),
            Some(cancel_rx.clone()),
            Some((fg_epoch_tx.subscribe(), fg_epoch)),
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
                match fetch_segment_with_retry(&http_w, &urls[idx], &hdrs, Some(&mut worker_cancel))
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
        Some(cancelled),
        Some(cancel_rx),
        Some((fg_epoch_tx.subscribe(), fg_epoch)),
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
            feed_prog.notify_waiters();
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
            _ = notify.notified() => {}
        }
    }

    feed_prog.notify_waiters();
    drop(stdin);
    for w in workers {
        let _ = w.await;
    }
}

async fn fetch_hls_segments_list(
    http: &Client,
    hls: &HlsInfo,
    cancel: Option<&mut CancelSignal>,
    cancel_err: &str,
) -> Result<HlsSegmentList, String> {
    if !hls.seg_urls.is_empty() {
        return Ok(HlsSegmentList {
            init_url: hls.init_url.clone(),
            seg_urls: hls.seg_urls.clone(),
            seg_durations: hls.seg_durations.clone(),
            is_fmp4: hls.is_fmp4,
        });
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
    Ok(HlsSegmentList {
        init_url: parsed.init_url,
        seg_urls: parsed.segment_urls,
        seg_durations: parsed.segment_durations,
        is_fmp4: parsed.is_fmp4,
    })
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
            hls_seg_durations: Vec::new(),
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
            seg_durations: vec![],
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
            hls_seg_durations: Vec::new(),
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

    #[test]
    fn validates_same_byte_stream_compatibility_before_splicing() {
        let base = ResolvedAudio {
            original_id: "vid_1".to_string(),
            resolved_id: "vid_1".to_string(),
            used_fallback: false,
            title: "Song".to_string(),
            artist: "Artist".to_string(),
            album: String::new(),
            duration: 180,
            thumbnail: String::new(),
            format_id: "140".to_string(),
            ext: "m4a".to_string(),
            acodec: "mp4a.40.2".to_string(),
            abr: 130,
            asr: 44100,
            mime_type: "audio/mp4".to_string(),
            total_size: 3_000_000,
            url: "https://cdn1.example.com/videoplayback".to_string(),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: 0,
            cache_filename: "vid_1_140.m4a".to_string(),
            hls: None,
            client_used: "android_vr".to_string(),
        };

        let mut same_fmt = base.clone();
        same_fmt.url = "https://cdn2.example.com/videoplayback".to_string();
        same_fmt.client_used = "ytdlp".to_string();
        assert!(is_same_byte_stream(&base, &same_fmt));

        let mut diff_fmt = base.clone();
        diff_fmt.format_id = "141".to_string();
        assert!(!is_same_byte_stream(&base, &diff_fmt));

        let mut diff_id = base.clone();
        diff_id.resolved_id = "alt_vid_2".to_string();
        assert!(!is_same_byte_stream(&base, &diff_id));

        let mut diff_ext = base.clone();
        diff_ext.ext = "webm".to_string();
        assert!(!is_same_byte_stream(&base, &diff_ext));

        let mut hls_url = base.clone();
        hls_url.url = "https://cdn.example.com/playlist.m3u8".to_string();
        assert!(!is_same_byte_stream(&base, &hls_url));

        let mut diff_size = base.clone();
        diff_size.total_size = 2_500_000;
        assert!(!is_same_byte_stream(&base, &diff_size));
    }

    #[tokio::test]
    async fn streams_full_fmp4_and_resumes_upstream_pcm_across_midstream_drops() {
        use axum::extract::State as AxumState;
        use axum::routing::get;
        use futures::StreamExt;

        let ff_candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("bin")
            .join(AppConfig::ffmpeg_bin_name());
        if !ff_candidate.exists() {
            return;
        }

        let tmp_root = std::env::temp_dir().join(format!("mymuse_stream_test_{}", now_ms()));
        let _ = std::fs::create_dir_all(&tmp_root);
        let fmp4_path = tmp_root.join("sample_fmp4.m4a");
        let wav_path = tmp_root.join("sample_src.wav");
        let webm_path = tmp_root.join("sample_opus.webm");

        // Generate 10s fMP4 (> HEAD_PROBE_BYTES when encoded at 256kbps? Use 256k or ~350KB) and 6s WAV
        let fmp4_status = tokio::process::Command::new(&ff_candidate)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=20",
                "-c:a",
                "aac",
                "-b:a",
                "256k",
                "-f",
                "mp4",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
                "-frag_duration",
                "1000000",
                "-y",
            ])
            .arg(&fmp4_path)
            .status()
            .await
            .expect("ffmpeg fmp4 gen");
        assert!(fmp4_status.success());

        let wav_status = tokio::process::Command::new(&ff_candidate)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=523:duration=8",
                "-ar",
                "44100",
                "-ac",
                "2",
                "-y",
            ])
            .arg(&wav_path)
            .status()
            .await
            .expect("ffmpeg wav gen");
        assert!(wav_status.success());

        let fmp4_bytes = Bytes::from(tokio::fs::read(&fmp4_path).await.unwrap());
        let wav_bytes = Bytes::from(tokio::fs::read(&wav_path).await.unwrap());
        assert!(fmp4_bytes.len() > 260 * 1024, "fmp4 fixture must span multiple range chunks");

        let webm_status = tokio::process::Command::new(&ff_candidate)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=20",
                "-c:a",
                "libopus",
                "-b:a",
                "256k",
                "-vbr",
                "off",
                "-f",
                "webm",
                "-y",
            ])
            .arg(&webm_path)
            .status()
            .await
            .expect("ffmpeg webm gen");
        assert!(webm_status.success());
        let webm_bytes = Bytes::from(tokio::fs::read(&webm_path).await.unwrap());
        assert!(webm_bytes.len() > 260 * 1024, "webm fixture must exceed head probe");

        #[derive(Clone)]
        struct MockRangeState {
            fmp4: Bytes,
            wav: Bytes,
            webm: Bytes,
            wav_reqs: Arc<AtomicUsize>,
            webm_range_starts: Arc<std::sync::Mutex<Vec<u64>>>,
        }

        let mock_state = MockRangeState {
            fmp4: fmp4_bytes.clone(),
            wav: wav_bytes.clone(),
            webm: webm_bytes.clone(),
            wav_reqs: Arc::new(AtomicUsize::new(0)),
            webm_range_starts: Arc::new(std::sync::Mutex::new(Vec::new())),
        };

        let app = axum::Router::new()
            .route(
                "/fmp4",
                get(|AxumState(st): AxumState<MockRangeState>, hdrs: HeaderMap| async move {
                    let range_str = hdrs.get(header::RANGE).and_then(|v| v.to_str().ok());
                    match parse_byte_range(range_str, st.fmp4.len() as u64) {
                        ByteRange::Invalid => StatusCode::RANGE_NOT_SATISFIABLE.into_response(),
                        ByteRange::Ok { is_range, start, end } => {
                            let slice = st.fmp4.slice(start as usize..=end as usize);
                            let mut h = HeaderMap::new();
                            set_header(&mut h, header::CONTENT_TYPE, "audio/mp4");
                            set_header(&mut h, header::ACCEPT_RANGES, "bytes");
                            set_header(&mut h, header::CONTENT_LENGTH, &slice.len().to_string());
                            if is_range {
                                set_header(
                                    &mut h,
                                    header::CONTENT_RANGE,
                                    &format!("bytes {start}-{end}/{}", st.fmp4.len()),
                                );
                                (StatusCode::PARTIAL_CONTENT, h, Body::from(slice)).into_response()
                            } else {
                                (StatusCode::OK, h, Body::from(slice)).into_response()
                            }
                        }
                    }
                }),
            )
            .route(
                "/wav",
                get(|AxumState(st): AxumState<MockRangeState>, hdrs: HeaderMap| async move {
                    let req_num = st.wav_reqs.fetch_add(1, Ordering::Relaxed);
                    let range_str = hdrs.get(header::RANGE).and_then(|v| v.to_str().ok());
                    match parse_byte_range(range_str, st.wav.len() as u64) {
                        ByteRange::Invalid => StatusCode::RANGE_NOT_SATISFIABLE.into_response(),
                        ByteRange::Ok { is_range, start, end } => {
                            // Intentionally truncate first request at 40% to force mid-stream Range resume
                            let effective_end = if req_num == 0 && start == 0 {
                                (st.wav.len() as u64 * 2 / 5).min(end)
                            } else {
                                end
                            };
                            let slice = st.wav.slice(start as usize..=effective_end as usize);
                            let mut h = HeaderMap::new();
                            set_header(&mut h, header::CONTENT_TYPE, "audio/wav");
                            set_header(&mut h, header::ACCEPT_RANGES, "bytes");
                            let body = Body::from(slice);
                            if is_range {
                                set_header(
                                    &mut h,
                                    header::CONTENT_RANGE,
                                    &format!("bytes {start}-{end}/{}", st.wav.len()),
                                );
                                (StatusCode::PARTIAL_CONTENT, h, body).into_response()
                            } else {
                                (StatusCode::OK, h, body).into_response()
                            }
                        }
                    }
                }),
            )
            .route(
                "/webm",
                get(|AxumState(st): AxumState<MockRangeState>, hdrs: HeaderMap| async move {
                    let range_str = hdrs.get(header::RANGE).and_then(|v| v.to_str().ok());
                    match parse_byte_range(range_str, st.webm.len() as u64) {
                        ByteRange::Invalid => StatusCode::RANGE_NOT_SATISFIABLE.into_response(),
                        ByteRange::Ok { is_range, start, end } => {
                            st.webm_range_starts.lock().unwrap().push(start);
                            let slice = st.webm.slice(start as usize..=end as usize);
                            let mut h = HeaderMap::new();
                            set_header(&mut h, header::CONTENT_TYPE, "audio/webm");
                            set_header(&mut h, header::ACCEPT_RANGES, "bytes");
                            set_header(&mut h, header::CONTENT_LENGTH, &slice.len().to_string());
                            if is_range {
                                set_header(
                                    &mut h,
                                    header::CONTENT_RANGE,
                                    &format!("bytes {start}-{end}/{}", st.webm.len()),
                                );
                                (StatusCode::PARTIAL_CONTENT, h, Body::from(slice)).into_response()
                            } else {
                                (StatusCode::OK, h, Body::from(slice)).into_response()
                            }
                        }
                    }
                }),
            )
            .with_state(mock_state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = Arc::new(AppConfig {
            bin_dir: tmp_root.join("bin"),
            audio_cache_dir: tmp_root.join("audio_cache"),
            mp3_cache_dir: tmp_root.join("mp3_cache"),
            ytdlp_cache_dir: tmp_root.join("ytdlp_cache"),
            resource_bin_dirs: vec![],
            downloads_dir: None,
        });
        let _ = std::fs::create_dir_all(&cfg.audio_cache_dir);
        let sidecars = Arc::new(SidecarManager::new(cfg.clone()));
        {
            let mut bins = sidecars.binaries.write().await;
            bins.ffmpeg_path = Some(ff_candidate.clone());
        }
        let innertube = Arc::new(InnertubeClient::new());
        let ytdlp = Arc::new(YtdlpRunner::new(sidecars.clone(), cfg.ytdlp_cache_dir.clone()));
        let pipeline = StreamPipeline::new(cfg.clone(), sidecars, ytdlp, innertube);

        let fmp4_resolved = ResolvedAudio {
            original_id: "testFmp4Id1".to_string(),
            resolved_id: "testFmp4Id1".to_string(),
            used_fallback: false,
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            album: String::new(),
            duration: 20,
            thumbnail: String::new(),
            format_id: "141".to_string(),
            ext: "m4a".to_string(),
            acodec: "mp4a.40.2".to_string(),
            abr: 256,
            asr: 44100,
            mime_type: "audio/mp4".to_string(),
            total_size: fmp4_bytes.len() as u64,
            url: format!("http://127.0.0.1:{port}/fmp4"),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: u64::MAX,
            cache_filename: "testFmp4Id1_141.m4a".to_string(),
            hls: None,
            client_used: "android_vr".to_string(),
        };

        // 1. Test MSE mode produces 100% of fMP4 bytes across multi-worker range requests
        let fg1 = pipeline.record_foreground_video("testFmp4Id1", true);
        let mse_resp = pipeline
            .stream_chunked_fmp4_live(
                &fmp4_resolved,
                "testFmp4Id1",
                "aac",
                "aac",
                &TrackHint::default(),
                0,
                fg1,
                LiveStreamMode::Mse,
                Some(&ff_candidate),
            )
            .await
            .expect("mse live resp");
        let mut mse_out = Vec::new();
        let mut mse_stream = mse_resp.into_body().into_data_stream();
        while let Some(chunk) = mse_stream.next().await {
            mse_out.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(mse_out.len(), fmp4_bytes.len(), "MSE stream must deliver full track without stopping after buffer 1");
        assert_eq!(mse_out.as_slice(), fmp4_bytes.as_ref());

        // 2. Test PCM mode decodes full 20s fMP4 stream seamlessly
        let fg2 = pipeline.record_foreground_video("testFmp4Id1", true);
        let pcm_resp = pipeline
            .stream_chunked_fmp4_live(
                &fmp4_resolved,
                "testFmp4Id1",
                "aac",
                "aac",
                &TrackHint::default(),
                0,
                fg2,
                LiveStreamMode::Pcm { sample_rate: 48000 },
                Some(&ff_candidate),
            )
            .await
            .expect("pcm live resp");
        let mut pcm_bytes = 0usize;
        let mut pcm_stream = pcm_resp.into_body().into_data_stream();
        while let Some(chunk) = pcm_stream.next().await {
            pcm_bytes += chunk.unwrap().len();
        }
        let decoded_secs = pcm_bytes as f64 / (48000.0 * 8.0);
        assert!(decoded_secs > 19.0, "PCM fMP4 stream must decode all ~20s, got {decoded_secs:.2}s");

        // 3. Test stream_upstream_audio_pcm resumes transparently when HTTP body drops at 40%
        let fg3 = pipeline.record_foreground_video("testWavId12", true);
        let wav_resolved = ResolvedAudio {
            original_id: "testWavId12".to_string(),
            resolved_id: "testWavId12".to_string(),
            used_fallback: false,
            title: "Wav".to_string(),
            artist: "Artist".to_string(),
            album: String::new(),
            duration: 8,
            thumbnail: String::new(),
            format_id: "wav".to_string(),
            ext: "wav".to_string(),
            acodec: "pcm_s16le".to_string(),
            abr: 1411,
            asr: 44100,
            mime_type: "audio/wav".to_string(),
            total_size: wav_bytes.len() as u64,
            url: format!("http://127.0.0.1:{port}/wav"),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: u64::MAX,
            cache_filename: "testWavId12_wav.wav".to_string(),
            hls: None,
            client_used: "audius".to_string(),
        };
        let wav_resp = pipeline
            .stream_upstream_audio_pcm(
                &wav_resolved,
                &ff_candidate,
                "testWavId12",
                "aac",
                "aac",
                &TrackHint::default(),
                0,
                48000,
                fg3,
            )
            .await
            .expect("wav pcm resp");
        let mut wav_pcm_bytes = 0usize;
        let mut wav_stream = wav_resp.into_body().into_data_stream();
        while let Some(chunk) = wav_stream.next().await {
            wav_pcm_bytes += chunk.unwrap().len();
        }
        let wav_secs = wav_pcm_bytes as f64 / (48000.0 * 8.0);
        assert!(mock_state.wav_reqs.load(Ordering::Relaxed) >= 2, "must issue Range resume request");
        assert!(wav_secs > 7.5, "PCM upstream stream must decode full ~8s across Range resume, got {wav_secs:.2}s");

        // 4. Test stream_pcm_continuation seamlessly resumes from timestamp 12.0s on an alternate source
        let fg4 = pipeline.record_foreground_video("testFmp4Id1", true);
        let (cont_tx, mut cont_rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
        let cont_cancelled = Arc::new(AtomicBool::new(false));
        let (_cont_cancel_tx, cont_cancel_rx) = watch::channel(false);
        let p_cont = pipeline.clone();
        let fmp4_cont = fmp4_resolved.clone();
        let ff_cont = ff_candidate.clone();
        let cont_handle = tokio::spawn(async move {
            p_cont
                .stream_pcm_continuation(
                    fmp4_cont,
                    &ff_cont,
                    "aac",
                    "aac",
                    &TrackHint::default(),
                    48000,
                    12.0,
                    cont_tx,
                    fg4,
                    cont_cancelled,
                    cont_cancel_rx,
                )
                .await;
        });
        let mut cont_bytes = 0usize;
        while let Some(item) = cont_rx.recv().await {
            cont_bytes += item.unwrap().len();
        }
        let _ = cont_handle.await;
        let cont_secs = cont_bytes as f64 / (48000.0 * 8.0);
        assert!(
            cont_secs > 7.0 && cont_secs < 9.5,
            "PCM continuation from 12s of 20s track should emit ~8s, got {cont_secs:.2}s"
        );

        // 5. Test stream_upstream_audio_pcm seeks Opus/WebM via EBML/Cues HTTP Range without downloading from byte 0
        let fg5 = pipeline.record_foreground_video("testWebmId1", true);
        let webm_resolved = ResolvedAudio {
            original_id: "testWebmId1".to_string(),
            resolved_id: "testWebmId1".to_string(),
            used_fallback: false,
            title: "Opus".to_string(),
            artist: "Artist".to_string(),
            album: String::new(),
            duration: 20,
            thumbnail: String::new(),
            format_id: "251".to_string(),
            ext: "webm".to_string(),
            acodec: "opus".to_string(),
            abr: 256,
            asr: 48000,
            mime_type: "audio/webm".to_string(),
            total_size: webm_bytes.len() as u64,
            url: format!("http://127.0.0.1:{port}/webm"),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: u64::MAX,
            cache_filename: "testWebmId1_251.webm".to_string(),
            hls: None,
            client_used: "visionos".to_string(),
        };
        let webm_resp = pipeline
            .stream_upstream_audio_pcm(
                &webm_resolved,
                &ff_candidate,
                "testWebmId1",
                "opus",
                "opus",
                &TrackHint::default(),
                12,
                48000,
                fg5,
            )
            .await
            .expect("webm cue seek pcm resp");
        assert_eq!(
            webm_resp
                .headers()
                .get("x-mymuse-seek-applied")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let mut webm_pcm_bytes = 0usize;
        let mut webm_stream = webm_resp.into_body().into_data_stream();
        while let Some(chunk) = webm_stream.next().await {
            webm_pcm_bytes += chunk.unwrap().len();
        }
        let webm_seek_secs = webm_pcm_bytes as f64 / (48000.0 * 8.0);
        let range_starts = mock_state.webm_range_starts.lock().unwrap().clone();
        assert!(
            range_starts.iter().any(|&s| s > 50_000),
            "WebM seek should jump to Cluster via HTTP Range instead of streaming from byte 0; starts={range_starts:?}"
        );
        assert!(
            webm_seek_secs > 6.5 && webm_seek_secs < 9.5,
            "WebM Cues seek to 12s of 20s track should emit ~8s PCM, got {webm_seek_secs:.2}s"
        );

        srv_handle.abort();
        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn hls_seek_start_uses_extinf_durations_and_ffmpeg_http_args() {
        let durs = vec![4.0, 6.0, 5.5, 4.5, 10.0];
        assert_eq!(compute_hls_seek_start(5, &durs, 30, 0.0), (0, 0.0));
        let (idx1, s1) = compute_hls_seek_start(5, &durs, 30, 11.0);
        assert_eq!(idx1, 2);
        assert!((s1 - 10.0).abs() < 1e-6);
        let (idx_end, s_end) = compute_hls_seek_start(5, &durs, 30, 99.0);
        assert_eq!(idx_end, 4);
        assert!((s_end - 20.0).abs() < 1e-6);

        // Uniform estimate when #EXTINF durations are empty
        let (idx_u, s_u) = compute_hls_seek_start(10, &[], 100, 45.0);
        assert_eq!(idx_u, 4);
        assert!((s_u - 40.0).abs() < 1e-6);

        let mut hdrs = HashMap::new();
        hdrs.insert("User-Agent".to_string(), "TestUA/1.0".to_string());
        hdrs.insert("Referer".to_string(), "https://example.org/".to_string());
        let ff_args = build_ffmpeg_http_input_args(
            Some("42.000"),
            "mp3",
            "https://cdn.example.com/track.mp3",
            &hdrs,
        );
        assert!(ff_args.windows(2).any(|w| w == ["-user_agent", "TestUA/1.0"]));
        assert!(ff_args.windows(2).any(|w| w == ["-ss", "42.000"]));
        assert!(ff_args.windows(2).any(|w| w == ["-multiple_requests", "1"]));
        assert!(ff_args.windows(2).any(|w| w == ["-seekable", "1"]));
        assert!(ff_args
            .windows(2)
            .any(|w| w[0] == "-headers" && w[1].contains("Referer: https://example.org/\r\n")));
    }

    #[test]
    fn parses_webm_init_and_cues_and_computes_sidx_seek_window() {
        let sidx_segs = vec![
            SidxSegment {
                byte_offset: 1000,
                byte_size: 90 * 1024,
                start_secs: 0.0,
            },
            SidxSegment {
                byte_offset: 1000 + 90 * 1024,
                byte_size: 320 * 1024,
                start_secs: 5.0,
            },
            SidxSegment {
                byte_offset: 1000 + 410 * 1024,
                byte_size: 160 * 1024,
                start_secs: 15.0,
            },
        ];
        // Normal middle-of-segment seek keeps 128KB..512KB around the segment size
        let (off1, start1, win1) = lookup_sidx_seek_window(&sidx_segs, 7, 256 * 1024).unwrap();
        assert_eq!(off1, 1000 + 90 * 1024);
        assert!((start1 - 5.0).abs() < 1e-6);
        assert_eq!(win1, 320 * 1024);

        // Seeking within 2s of next segment boundary expands window to cover next segment
        let (_, _, win_boundary) = lookup_sidx_seek_window(&sidx_segs, 14, 256 * 1024).unwrap();
        assert_eq!(win_boundary, 480 * 1024);

        // Build minimal valid EBML + Segment(Info + Tracks + Cues) bytes
        let mut webm = Vec::new();
        // EBML header (0x1A45DFA3, size 4 -> 0x84, dummy 4 bytes)
        webm.extend_from_slice(&[0x1A, 0x45, 0xDF, 0xA3, 0x84, 0x42, 0x86, 0x81, 0x01]);
        // Segment (0x18538067, unknown size 8-byte VINT)
        let seg_start = webm.len();
        webm.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        let seg_payload = webm.len() as u64;
        // Info (0x1549A966, size 6: TimecodeScale 0x2AD7B1 = 1_000_000 (3 bytes: 0x0F4240))
        webm.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x87, 0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]);
        // Tracks (0x1654AE6B, size 1: dummy byte)
        webm.extend_from_slice(&[0x16, 0x54, 0xAE, 0x6B, 0x81, 0x00]);
        // Cues (0x1C53BB6B): two CuePoints at t=0ms (off=500) and t=10000ms (off=250000)
        // CuePoint 1: 0xBB len=9 -> 0xB3 len=1 val=0 (3B) + 0xB7 len=4 -> 0xF1 len=2 val=500 (6B)
        // CuePoint 2: 0xBB len=11 -> 0xB3 len=2 val=10000 (4B) + 0xB7 len=5 -> 0xF1 len=3 val=250000 (7B)
        let cues_body: Vec<u8> = vec![
            0xBB, 0x89, 0xB3, 0x81, 0x00, 0xB7, 0x84, 0xF1, 0x82, 0x01, 0xF4,
            0xBB, 0x8B, 0xB3, 0x82, 0x27, 0x10, 0xB7, 0x85, 0xF1, 0x83, 0x03, 0xD0, 0x90,
        ];
        webm.extend_from_slice(&[0x1C, 0x53, 0xBB, 0x6B, (0x80 | cues_body.len() as u8)]);
        webm.extend_from_slice(&cues_body);
        // Cluster marker (0x1F43B675)
        webm.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0x81, 0x00]);

        let parsed = parse_webm_init_and_cues(&webm);
        assert!(parsed.is_webm);
        assert!(parsed.has_cues);
        assert_eq!(parsed.seg_payload_offset, seg_payload);
        assert_eq!(parsed.cues.len(), 2);
        assert_eq!(parsed.cues[0].byte_offset, seg_payload + 500);
        assert!((parsed.cues[0].start_secs - 0.0).abs() < 1e-6);
        assert_eq!(parsed.cues[1].byte_offset, seg_payload + 250_000);
        assert!((parsed.cues[1].start_secs - 10.0).abs() < 1e-6);
        // init_bytes should contain EBML + unknown-size Segment header + Info + Tracks (excluding Cues/Cluster)
        assert!(parsed.init_bytes.len() < webm.len() - cues_body.len());
        assert_eq!(&parsed.init_bytes[seg_start..seg_start + 12], &[0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        let (seek_off, seek_secs) = lookup_webm_cue_seek(&parsed.cues, 15).unwrap();
        assert_eq!(seek_off, seg_payload + 250_000);
        assert!((seek_secs - 10.0).abs() < 1e-6);
    }

    #[test]
    fn evicts_poisoned_caches_and_purges_corrupt_disk_cache() {
        let tmp_root = std::env::temp_dir().join(format!("mymuse_evict_{}", now_ms()));
        let cfg = Arc::new(AppConfig {
            bin_dir: tmp_root.join("bin"),
            audio_cache_dir: tmp_root.join("audio"),
            mp3_cache_dir: tmp_root.join("mp3"),
            ytdlp_cache_dir: tmp_root.join("ytdlp"),
            resource_bin_dirs: vec![],
            downloads_dir: None,
        });
        std::fs::create_dir_all(&cfg.audio_cache_dir).unwrap();
        let sidecars = Arc::new(SidecarManager::new(cfg.clone()));
        let ytdlp = Arc::new(YtdlpRunner::new(sidecars.clone(), cfg.ytdlp_cache_dir.clone()));
        let innertube = Arc::new(InnertubeClient::new());
        let pipeline = StreamPipeline::new(cfg, sidecars, ytdlp, innertube);

        let vid = "poisonVid11";
        let resolved_id = "altVid22222";
        let cached_path = pipeline.audio_disk_cache.file_path("poisonVid11_251.webm");
        std::fs::write(&cached_path, b"corrupt-webm-bytes").unwrap();
        assert!(
            pipeline
                .find_disk_cached_by_video_id(vid, "opus", "auto")
                .is_some()
        );

        let sample = ResolvedAudio {
            original_id: vid.to_string(),
            resolved_id: resolved_id.to_string(),
            used_fallback: true,
            title: "T".to_string(),
            artist: "A".to_string(),
            album: String::new(),
            duration: 180,
            thumbnail: String::new(),
            format_id: "140".to_string(),
            ext: "m4a".to_string(),
            acodec: "mp4a.40.2".to_string(),
            abr: 130,
            asr: 44100,
            mime_type: "audio/mp4".to_string(),
            total_size: 1000,
            url: "https://example.com/bad".to_string(),
            headers: HashMap::new(),
            available_at_ms: 0,
            expires_at_ms: u64::MAX,
            cache_filename: "poisonVid11_140.m4a".to_string(),
            hls: None,
            client_used: "android_vr".to_string(),
        };
        pipeline
            .resolved_cache
            .set(format!("{vid}:aac:std"), sample.clone());
        pipeline.fallback_id_map.set(vid.to_string(), resolved_id.to_string());
        pipeline.mp4_init_cache.set(
            format!("{resolved_id}:140"),
            Mp4InitIndex {
                init_bytes: Bytes::from_static(b"init"),
                head_bytes: Bytes::from_static(b"head"),
                total_size: 1000,
                duration_secs: 180.0,
                is_fmp4: true,
                has_sidx: false,
                sidx_end_offset: 0,
                segments: Vec::new(),
            },
        );

        pipeline.evict_track_resolution_caches(vid, "aac", "auto", Some(&sample));
        assert!(pipeline.resolved_cache.get(&format!("{vid}:aac:std")).is_none());
        assert!(pipeline.mp4_init_cache.get(&format!("{resolved_id}:140")).is_none());
        assert!(pipeline.fallback_id_map.get(vid).is_none());

        pipeline.purge_disk_cache_for_video(vid, "opus", "auto");
        assert!(!cached_path.exists());
        assert!(
            pipeline
                .find_disk_cached_by_video_id(vid, "opus", "auto")
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn stream_pacer_allows_initial_burst_then_throttles_long_streams() {
        let mut pcm = StreamPacer::pcm(48_000);
        // Within 3s burst (~1.15 MB): no pacing sleep needed
        assert!(pcm.delay_for_len(768 * 1024).is_none());
        // Beyond burst: must schedule future deadline instead of pumping unlimited RAM
        assert!(pcm.delay_for_len(768 * 1024).is_some());

        let mut mse = StreamPacer::long_mse();
        assert!(mse.delay_for_len(1024 * 1024).is_none());
        assert!(mse.delay_for_len(1024 * 1024).is_some());
    }

    #[test]
    fn cached_needs_pcm_limits_decoding_to_unplayable_containers() {
        assert!(cached_needs_pcm("audio/webm; codecs=opus"));
        assert!(cached_needs_pcm("audio/ogg"));
        assert!(!cached_needs_pcm("audio/mp4"));
        assert!(!cached_needs_pcm("audio/mpeg"));
        assert!(!cached_needs_pcm("audio/flac"));
        assert!(!cached_needs_pcm("audio/wav"));
    }
}
