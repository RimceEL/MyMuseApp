use crate::innertube::{InnertubeClient, TrackHint};
use crate::ytdlp::{AudioFormatInfo, ExtractedMedia};
use futures::future::join_all;
use futures::stream::{FuturesUnordered, StreamExt};
use once_cell::sync::Lazy;
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use regex::Regex;
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;
use tokio::time::{sleep_until, timeout, Instant};
use url::Url;

const SC_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const PATH_ESCAPE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'[')
    .add(b']')
    .add(b'&')
    .add(b'+')
    .add(b'=')
    .add(b'\'');

const SOURCE_COOLDOWN_MS: u64 = 45_000;
const SC_CLIENT_TTL_MS: u64 = 12 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
struct ScClientCache {
    client_id: String,
    fetched_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariantFlags {
    pub remix: bool,
    pub live: bool,
    pub acoustic: bool,
    pub cover: bool,
    pub karaoke: bool,
    pub instrumental: bool,
    pub slowed: bool,
    pub sped_up: bool,
    pub nightcore: bool,
    pub eight_d: bool,
    pub mashup: bool,
    pub bass_boosted: bool,
    pub tribute: bool,
    pub lofi: bool,
    pub piano: bool,
    pub orchestral: bool,
}

#[derive(Debug, Clone)]
pub struct NormalizedTrackQuery {
    pub raw_title: String,
    pub raw_artist: String,
    pub search_query: String,
    pub core_title: String,
    pub title_tokens: Vec<String>,
    pub artist_phrase: String,
    pub artist_tokens: Vec<String>,
    pub variants: VariantFlags,
    pub duration_seconds: u64,
}

#[derive(Debug, Clone)]
pub struct RankedSourceCandidate {
    pub media: ExtractedMedia,
    pub resolved_id: String,
    pub source_name: String,
    pub quality_tier: u8,
    pub top_abr: f64,
    pub match_score: f64,
}

#[derive(Debug, Clone)]
pub struct ParsedHlsPlaylist {
    pub init_url: Option<String>,
    pub is_fmp4: bool,
    pub segment_urls: Vec<String>,
    pub segment_durations: Vec<f64>,
}

/// Resolves fast, high-quality & lossless audio fallbacks (Audius, Internet Archive FLAC,
/// SoundCloud, Bandcamp, and strict InnerTube Music alternatives) prior to `yt-dlp`.
pub struct ExternalSourceResolver {
    http: Client,
    sc_client: Arc<RwLock<Option<ScClientCache>>>,
    sc_cooldown_until_ms: AtomicU64,
    audius_cooldown_until_ms: AtomicU64,
    archive_cooldown_until_ms: AtomicU64,
    bandcamp_cooldown_until_ms: AtomicU64,
}

impl ExternalSourceResolver {
    pub fn new(http: Client) -> Self {
        Self {
            http,
            sc_client: Arc::new(RwLock::new(None)),
            sc_cooldown_until_ms: AtomicU64::new(0),
            audius_cooldown_until_ms: AtomicU64::new(0),
            archive_cooldown_until_ms: AtomicU64::new(0),
            bandcamp_cooldown_until_ms: AtomicU64::new(0),
        }
    }

    /// Keeps startup zero-cost: SoundCloud guest `client_id` is fetched lazily on first fallback.
    pub async fn warm_up(&self) {}

    pub fn mark_source_error(&self, source_name: &str) {
        let until = now_ms_u64() + SOURCE_COOLDOWN_MS;
        match source_name {
            "soundcloud" => self.sc_cooldown_until_ms.store(until, Ordering::Relaxed),
            "audius" => self.audius_cooldown_until_ms.store(until, Ordering::Relaxed),
            "archive" => self.archive_cooldown_until_ms.store(until, Ordering::Relaxed),
            "bandcamp" => self.bandcamp_cooldown_until_ms.store(until, Ordering::Relaxed),
            _ => {}
        }
    }

    fn is_cooled_down(&self, source_name: &str, now: u64) -> bool {
        let until = match source_name {
            "soundcloud" => self.sc_cooldown_until_ms.load(Ordering::Relaxed),
            "audius" => self.audius_cooldown_until_ms.load(Ordering::Relaxed),
            "archive" => self.archive_cooldown_until_ms.load(Ordering::Relaxed),
            "bandcamp" => self.bandcamp_cooldown_until_ms.load(Ordering::Relaxed),
            _ => 0,
        };
        now < until
    }

    /// Searches all enabled fast sources concurrently after InnerTube direct failure,
    /// verifies strict track/artist/variant/duration match, and selects highest quality.
    pub async fn resolve_best_fast_fallback(
        &self,
        innertube: &InnertubeClient,
        video_id: &str,
        preferred_codec: &str,
        format_pref: &str,
        hint: &TrackHint,
        excluded_sources: &[&str],
    ) -> Option<(ExtractedMedia, String)> {
        let working_hint = self.enrich_hint_if_needed(innertube, video_id, hint).await;
        let query = prepare_track_query(&working_hint);
        if query.title_tokens.is_empty() {
            return None;
        }

        let now = now_ms_u64();
        let turbo_mode = format_pref == "turbo";

        let allow_audius = !excluded_sources.contains(&"audius")
            && !self.is_cooled_down("audius", now);
        let allow_archive = !turbo_mode
            && !excluded_sources.contains(&"archive")
            && !self.is_cooled_down("archive", now);
        let allow_sc = !excluded_sources.contains(&"soundcloud")
            && !self.is_cooled_down("soundcloud", now);
        let allow_it_alt = !excluded_sources.contains(&"innertube_alt");
        let allow_bandcamp = !excluded_sources.contains(&"bandcamp")
            && !self.is_cooled_down("bandcamp", now);

        type BoxedSourceFut<'a> =
            Pin<Box<dyn Future<Output = Option<RankedSourceCandidate>> + Send + 'a>>;
        let mut futs: FuturesUnordered<BoxedSourceFut<'_>> = FuturesUnordered::new();

        if allow_audius {
            futs.push(Box::pin(async {
                timeout(Duration::from_millis(2000), self.search_audius_best(&query))
                    .await
                    .ok()
                    .flatten()
            }));
        }
        if allow_archive {
            futs.push(Box::pin(async {
                timeout(Duration::from_millis(2900), self.search_archive_flac_best(&query))
                    .await
                    .ok()
                    .flatten()
            }));
        }
        if allow_sc {
            futs.push(Box::pin(async {
                timeout(Duration::from_millis(2200), self.search_soundcloud_best(&query))
                    .await
                    .ok()
                    .flatten()
            }));
        }
        if allow_it_alt {
            futs.push(Box::pin(async {
                timeout(
                    Duration::from_millis(2000),
                    self.search_innertube_alt_best(innertube, video_id, preferred_codec, &query),
                )
                .await
                .ok()
                .flatten()
            }));
        }
        if allow_bandcamp {
            futs.push(Box::pin(async {
                timeout(Duration::from_millis(1900), self.search_bandcamp_best(&query))
                    .await
                    .ok()
                    .flatten()
            }));
        }

        let mut pool: Vec<RankedSourceCandidate> = Vec::new();
        let hard_deadline = Instant::now() + Duration::from_millis(2950);
        let mut grace_deadline: Option<Instant> = None;

        while !futs.is_empty() {
            let active_deadline = match grace_deadline {
                Some(g) => g.min(hard_deadline),
                None => hard_deadline,
            };
            tokio::select! {
                biased;
                maybe_res = futs.next() => {
                    match maybe_res {
                        Some(Some(cand)) => {
                            let hit_lossless = !turbo_mode && cand.quality_tier >= 4;
                            let hit_turbo = turbo_mode && cand.top_abr >= 96.0 && cand.top_abr <= 170.0;
                            let tier = cand.quality_tier;
                            pool.push(cand);
                            if hit_lossless || hit_turbo {
                                break;
                            }
                            let grace_ms = if tier >= 3 { 350 } else { 550 };
                            let next_g = Instant::now() + Duration::from_millis(grace_ms);
                            grace_deadline = Some(match grace_deadline {
                                Some(prev) => prev.min(next_g),
                                None => next_g,
                            });
                        }
                        Some(None) => {}
                        None => break,
                    }
                }
                _ = sleep_until(active_deadline) => break,
            }
        }

        if pool.is_empty() {
            return None;
        }

        pool.sort_by(|a, b| compare_ranked_candidates(a, b, format_pref));
        let winner = pool.into_iter().next()?;
        Some((winner.media, winner.resolved_id))
    }

    async fn enrich_hint_if_needed(
        &self,
        innertube: &InnertubeClient,
        video_id: &str,
        hint: &TrackHint,
    ) -> TrackHint {
        let mut working = hint.clone();
        let missing_title = working.title.as_deref().unwrap_or("").trim().is_empty();
        let missing_dur = working.duration_seconds.unwrap_or(0) == 0;
        if missing_title || missing_dur {
            if let Some(meta) = innertube.get_track_metadata(video_id).await {
                if missing_title {
                    working.title = meta.title;
                }
                if working.artist.as_deref().unwrap_or("").trim().is_empty() {
                    working.artist = meta.artist;
                }
                if missing_dur {
                    working.duration_seconds = meta.duration_seconds;
                }
            }
        }

        let parsed = prepare_track_query(&working);
        let need_canonical_refinement = !parsed.title_tokens.is_empty()
            && (working.duration_seconds.unwrap_or(0) == 0 || parsed.artist_tokens.is_empty());
        if need_canonical_refinement {
            if let Some(itunes_meta) = self.fetch_itunes_canonical_hint(&parsed.search_query, &parsed).await {
                if working.duration_seconds.unwrap_or(0) == 0 {
                    working.duration_seconds = itunes_meta.duration_seconds;
                }
                if parsed.artist_tokens.is_empty() {
                    working.artist = itunes_meta.artist.or(working.artist);
                }
                if itunes_meta.title.as_deref().is_some_and(|t| !t.is_empty()) {
                    working.title = itunes_meta.title;
                }
            }
        }
        working
    }

    async fn fetch_itunes_canonical_hint(
        &self,
        term: &str,
        base_query: &NormalizedTrackQuery,
    ) -> Option<TrackHint> {
        let res = self
            .http
            .get("https://itunes.apple.com/search")
            .query(&[("term", term), ("media", "music"), ("entity", "song"), ("limit", "3")])
            .timeout(Duration::from_millis(1000))
            .send()
            .await
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        let json: Value = res.json().await.ok()?;
        let results = json.get("results")?.as_array()?;
        for item in results {
            let track_name = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let artist_name = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("").trim();
            let dur_ms = item.get("trackTimeMillis").and_then(|v| v.as_u64()).unwrap_or(0);
            let dur_s = (dur_ms + 500) / 1000;
            if track_name.is_empty() || dur_s < 35 {
                continue;
            }
            if score_and_verify_match(base_query, track_name, artist_name, "", dur_s, false).is_some() {
                return Some(TrackHint {
                    title: Some(track_name.to_string()),
                    artist: Some(artist_name.to_string()),
                    duration_seconds: Some(dur_s),
                });
            }
        }
        None
    }

    async fn search_audius_best(
        &self,
        query: &NormalizedTrackQuery,
    ) -> Option<RankedSourceCandidate> {
        let res = match self
            .http
            .get("https://api.audius.co/v1/tracks/search")
            .query(&[
                ("query", query.search_query.as_str()),
                ("limit", "8"),
                ("app_name", "MyMuseApp"),
            ])
            .timeout(Duration::from_millis(1700))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                self.mark_source_error("audius");
                return None;
            }
        };
        if res.status().is_server_error() || res.status().as_u16() == 429 {
            self.mark_source_error("audius");
            return None;
        }
        if !res.status().is_success() {
            return None;
        }

        let json: Value = res.json().await.ok()?;
        let items = json.get("data")?.as_array()?;

        let mut best: Option<RankedSourceCandidate> = None;
        for item in items {
            if item.get("is_delete").and_then(|v| v.as_bool()) == Some(true)
                || item.get("is_available").and_then(|v| v.as_bool()) == Some(false)
                || item.get("is_streamable").and_then(|v| v.as_bool()) == Some(false)
                || item.get("is_stream_gated").and_then(|v| v.as_bool()) == Some(true)
            {
                continue;
            }
            if item.pointer("/access/stream").and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }

            let track_id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let artist = item
                .pointer("/user/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let tags = item.get("tags").and_then(|v| v.as_str()).unwrap_or("");
            let dur = item.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
            if track_id.is_empty() || title.is_empty() {
                continue;
            }

            // Reject Audius explicitly declared covers when user didn't ask for a cover
            let has_cover_meta = item
                .get("cover_original_song_title")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            if has_cover_meta && !query.variants.cover {
                continue;
            }
            if !loose_token_prefilter(query, title, artist) {
                continue;
            }

            let Some(mut score) = score_and_verify_match(query, title, artist, tags, dur, true) else {
                continue;
            };
            if item.pointer("/user/is_verified").and_then(|v| v.as_bool()) == Some(true) {
                score += 0.04;
            }

            let mut formats: Vec<AudioFormatInfo> = Vec::new();
            let is_dl_allowed = item.get("is_downloadable").and_then(|v| v.as_bool()) == Some(true)
                && item.get("is_original_available").and_then(|v| v.as_bool()) == Some(true)
                && item.get("is_download_gated").and_then(|v| v.as_bool()) != Some(true)
                && item.pointer("/access/download").and_then(|v| v.as_bool()) == Some(true);
            let orig_name = item
                .get("orig_filename")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let lossless_ext = if orig_name.ends_with(".flac") {
                Some(("flac", "flac", 1000.0))
            } else if orig_name.ends_with(".wav") {
                Some(("wav", "pcm_s16le", 1411.0))
            } else {
                None
            };

            if is_dl_allowed {
                if let (Some((ext, codec, abr)), Some(dl_url)) = (
                    lossless_ext,
                    item.pointer("/download/url")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| s.starts_with("https://")),
                ) {
                    formats.push(AudioFormatInfo {
                        format_id: format!("lossless_{ext}"),
                        ext: ext.to_string(),
                        acodec: codec.to_string(),
                        abr,
                        asr: 48000,
                        filesize: 0,
                        filesize_approx: 0,
                        protocol: "https".to_string(),
                        url: dl_url.to_string(),
                        available_at: 0,
                        http_headers: HashMap::new(),
                        is_drc: false,
                        hls_segments: Vec::new(),
                        hls_seg_durations: Vec::new(),
                        hls_init_url: None,
                        hls_is_fmp4: false,
                    });
                }
            }

            if let Some(stream_url) = item
                .pointer("/stream/url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| s.starts_with("https://"))
            {
                formats.push(AudioFormatInfo {
                    format_id: "mp3_320".to_string(),
                    ext: "mp3".to_string(),
                    acodec: "mp3".to_string(),
                    abr: 320.0,
                    asr: 48000,
                    filesize: 0,
                    filesize_approx: 0,
                    protocol: "https".to_string(),
                    url: stream_url.to_string(),
                    available_at: 0,
                    http_headers: HashMap::new(),
                    is_drc: false,
                    hls_segments: Vec::new(),
                    hls_seg_durations: Vec::new(),
                    hls_init_url: None,
                    hls_is_fmp4: false,
                });
            }

            if formats.is_empty() {
                continue;
            }

            let top_fmt = formats.first().unwrap();
            let quality_tier = if top_fmt.ext == "flac" || top_fmt.ext == "wav" {
                4
            } else {
                3
            };
            let thumb = item
                .pointer("/artwork/480x480")
                .or_else(|| item.pointer("/artwork/150x150"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let cand = RankedSourceCandidate {
                resolved_id: format!("aud_{track_id}"),
                source_name: "audius".to_string(),
                quality_tier,
                top_abr: top_fmt.abr,
                match_score: score,
                media: ExtractedMedia {
                    id: format!("aud_{track_id}"),
                    title: title.to_string(),
                    artist: artist.to_string(),
                    album: String::new(),
                    duration: dur,
                    thumbnail: thumb,
                    audio_formats: formats,
                    client_used: "audius".to_string(),
                },
            };

            if best.as_ref().is_none_or(|cur| {
                (cand.quality_tier, cand.top_abr as u64, (cand.match_score * 100.0) as u64)
                    > (cur.quality_tier, cur.top_abr as u64, (cur.match_score * 100.0) as u64)
            }) {
                best = Some(cand);
            }
        }
        best
    }

    async fn search_archive_flac_best(
        &self,
        query: &NormalizedTrackQuery,
    ) -> Option<RankedSourceCandidate> {
        let title_clean = sanitize_lucene_terms(&query.core_title);
        if title_clean.is_empty() {
            return None;
        }
        let artist_clean = sanitize_lucene_terms(&query.artist_phrase);
        let lucene_q = if artist_clean.is_empty() {
            format!("mediatype:(audio OR etree) AND format:FLAC AND title:({title_clean})")
        } else {
            format!(
                "mediatype:(audio OR etree) AND format:FLAC AND ({title_clean}) AND ({artist_clean})"
            )
        };

        let res = match self
            .http
            .get("https://archive.org/advancedsearch.php")
            .query(&[
                ("q", lucene_q.as_str()),
                ("fl[]", "identifier"),
                ("fl[]", "title"),
                ("fl[]", "creator"),
                ("output", "json"),
                ("rows", "4"),
            ])
            .timeout(Duration::from_millis(2100))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                self.mark_source_error("archive");
                return None;
            }
        };
        if res.status().is_server_error() || res.status().as_u16() == 429 {
            self.mark_source_error("archive");
            return None;
        }
        if !res.status().is_success() {
            return None;
        }

        let json: Value = res.json().await.ok()?;
        let docs = json.pointer("/response/docs")?.as_array()?;
        let mut item_ids: Vec<(String, String, String)> = Vec::new();
        for d in docs.iter().take(2) {
            let id = d.get("identifier").and_then(|v| v.as_str()).unwrap_or("").trim();
            if id.is_empty() {
                continue;
            }
            let doc_title = d.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let doc_creator = match d.get("creator") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(Value::Array(arr)) => arr
                    .first()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                _ => String::new(),
            };
            item_ids.push((id.to_string(), doc_title.to_string(), doc_creator));
        }

        let meta_futs = item_ids.into_iter().map(|(id, doc_title, doc_creator)| async move {
            let meta_url = format!("https://archive.org/metadata/{id}/files");
            let mres = self
                .http
                .get(&meta_url)
                .timeout(Duration::from_millis(1400))
                .send()
                .await
                .ok()?;
            if !mres.status().is_success() {
                return None;
            }
            let mjson = mres.json::<Value>().await.ok()?;
            Some((id, doc_title, doc_creator, mjson))
        });

        let mut best: Option<RankedSourceCandidate> = None;
        for entry in join_all(meta_futs).await.into_iter().flatten() {
            let (id, doc_title, doc_creator, mjson) = entry;
            let Some(files) = mjson.get("result").and_then(|v| v.as_array()) else {
                continue;
            };

            for f in files {
                let fmt_str = f.get("format").and_then(|v| v.as_str()).unwrap_or("");
                let fmt_lower = fmt_str.to_ascii_lowercase();
                if !fmt_lower.contains("flac") {
                    continue;
                }
                let fname = f.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                if fname.is_empty() || !fname.to_ascii_lowercase().ends_with(".flac") {
                    continue;
                }
                let ftitle = f
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(doc_title.as_str());
                let fcreator = f
                    .get("creator")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(doc_creator.as_str());
                let falbum = f.get("album").and_then(|v| v.as_str()).unwrap_or("").trim();
                let dur = parse_archive_duration(f.get("length"));
                let size = f
                    .get("size")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| f.get("size").and_then(|v| v.as_u64()))
                    .unwrap_or(0);

                // Avoid huge multi-hour full concert single files unless duration matches target
                if dur == 0 && size > 90 * 1024 * 1024 {
                    continue;
                }
                if !loose_token_prefilter(query, ftitle, fcreator) {
                    continue;
                }

                let Some(score) = score_and_verify_match(query, ftitle, fcreator, falbum, dur, false)
                else {
                    continue;
                };

                let encoded_file = utf8_percent_encode(fname, PATH_ESCAPE_SET).to_string();
                let dl_url = format!("https://archive.org/download/{id}/{encoded_file}");
                let abr = if fmt_lower.contains("24bit") { 1411.0 } else { 950.0 };

                let fmt = AudioFormatInfo {
                    format_id: "flac".to_string(),
                    ext: "flac".to_string(),
                    acodec: "flac".to_string(),
                    abr,
                    asr: if fmt_lower.contains("24bit") { 96000 } else { 44100 },
                    filesize: size,
                    filesize_approx: size,
                    protocol: "https".to_string(),
                    url: dl_url,
                    available_at: 0,
                    http_headers: HashMap::new(),
                    is_drc: false,
                    hls_segments: Vec::new(),
                    hls_seg_durations: Vec::new(),
                    hls_init_url: None,
                    hls_is_fmp4: false,
                };

                let cand = RankedSourceCandidate {
                    resolved_id: format!("ia_{id}"),
                    source_name: "archive".to_string(),
                    quality_tier: 4,
                    top_abr: abr,
                    match_score: score,
                    media: ExtractedMedia {
                        id: format!("ia_{id}"),
                        title: ftitle.to_string(),
                        artist: fcreator.to_string(),
                        album: falbum.to_string(),
                        duration: dur,
                        thumbnail: String::new(),
                        audio_formats: vec![fmt],
                        client_used: "archive".to_string(),
                    },
                };
                if best.as_ref().is_none_or(|cur| cand.match_score > cur.match_score) {
                    best = Some(cand);
                }
            }
        }
        best
    }

    async fn get_or_refresh_sc_client_id(&self, force_refresh: bool) -> Option<String> {
        let now = now_ms_u64();
        if !force_refresh {
            let guard = self.sc_client.read().await;
            if let Some(ref c) = *guard {
                if now.saturating_sub(c.fetched_at_ms) < SC_CLIENT_TTL_MS {
                    return Some(c.client_id.clone());
                }
            }
        }

        static SCRIPT_RE: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r#"src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)""#).unwrap()
        });
        static CLIENT_ID_RE: Lazy<Regex> =
            Lazy::new(|| Regex::new(r#"client_id\s*:\s*["']([a-zA-Z0-9]{20,40})["']"#).unwrap());

        let html = self
            .http
            .get("https://soundcloud.com")
            .header("User-Agent", SC_UA)
            .timeout(Duration::from_millis(2500))
            .send()
            .await
            .ok()?
            .text()
            .await
            .ok()?;

        let script_urls: Vec<String> = SCRIPT_RE
            .captures_iter(&html)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();

        for js_url in script_urls.into_iter().rev().take(4) {
            let Ok(js_res) = self
                .http
                .get(&js_url)
                .header("User-Agent", SC_UA)
                .timeout(Duration::from_millis(2000))
                .send()
                .await
            else {
                continue;
            };
            let Ok(js_text) = js_res.text().await else {
                continue;
            };
            // Scan only tiny windows around literal "client_id" occurrences instead of running regex over multi-MB JS
            for (idx, _) in js_text.match_indices("client_id") {
                let end = (idx + 64).min(js_text.len());
                let slice = &js_text[idx..end];
                if let Some(cap) = CLIENT_ID_RE.captures(slice) {
                    if let Some(m) = cap.get(1) {
                        let cid = m.as_str().to_string();
                        *self.sc_client.write().await = Some(ScClientCache {
                            client_id: cid.clone(),
                            fetched_at_ms: now_ms_u64(),
                        });
                        return Some(cid);
                    }
                }
            }
        }
        None
    }

    async fn search_soundcloud_best(
        &self,
        query: &NormalizedTrackQuery,
    ) -> Option<RankedSourceCandidate> {
        let mut client_id = self.get_or_refresh_sc_client_id(false).await?;

        let mut res = match self
            .http
            .get("https://api-v2.soundcloud.com/search/tracks")
            .query(&[
                ("q", query.search_query.as_str()),
                ("client_id", client_id.as_str()),
                ("limit", "8"),
            ])
            .header("User-Agent", SC_UA)
            .timeout(Duration::from_millis(2100))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                self.mark_source_error("soundcloud");
                return None;
            }
        };

        if res.status().as_u16() == 401 || res.status().as_u16() == 403 {
            client_id = self.get_or_refresh_sc_client_id(true).await?;
            res = self
                .http
                .get("https://api-v2.soundcloud.com/search/tracks")
                .query(&[
                    ("q", query.search_query.as_str()),
                    ("client_id", client_id.as_str()),
                    ("limit", "8"),
                ])
                .header("User-Agent", SC_UA)
                .timeout(Duration::from_millis(1600))
                .send()
                .await
                .ok()?;
        }

        if res.status().is_server_error() || res.status().as_u16() == 429 {
            self.mark_source_error("soundcloud");
            return None;
        }
        if !res.status().is_success() {
            return None;
        }

        let json: Value = res.json().await.ok()?;
        let items = json.get("collection")?.as_array()?;

        struct ScPicked<'a> {
            id: u64,
            title: String,
            artist: String,
            dur_s: u64,
            thumb: String,
            score: f64,
            transcoding: &'a Value,
            preset: String,
            is_hls: bool,
            abr: f64,
        }

        let mut candidates: Vec<ScPicked<'_>> = Vec::new();
        for item in items {
            let policy = item.get("policy").and_then(|v| v.as_str()).unwrap_or("");
            if policy != "ALLOW" {
                continue;
            }
            if item.get("snipped").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            let dur_ms = item.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
            let full_ms = item.get("full_duration").and_then(|v| v.as_u64()).unwrap_or(dur_ms);
            let min_ms = if query.duration_seconds == 0 || query.duration_seconds >= 45 {
                35_000
            } else {
                10_000
            };
            if dur_ms < min_ms || (full_ms > 0 && dur_ms * 10 < full_ms * 9) {
                continue;
            }
            let dur_s = (dur_ms + 500) / 1000;
            let track_id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let artist = item
                .pointer("/user/username")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let tags = item.get("tag_list").and_then(|v| v.as_str()).unwrap_or("");
            if track_id == 0 || title.is_empty() || !loose_token_prefilter(query, title, artist) {
                continue;
            }

            let Some(mut score) = score_and_verify_match(query, title, artist, tags, dur_s, true)
            else {
                continue;
            };
            if item.pointer("/user/verified").and_then(|v| v.as_bool()) == Some(true) {
                score += 0.04;
            }

            let Some(transcodings) = item.pointer("/media/transcodings").and_then(|v| v.as_array())
            else {
                continue;
            };

            let picked_tr = pick_best_sc_transcoding(transcodings);
            if let Some((tr, preset, is_hls, abr)) = picked_tr {
                let thumb = item
                    .get("artwork_url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                candidates.push(ScPicked {
                    id: track_id,
                    title: title.to_string(),
                    artist: artist.to_string(),
                    dur_s,
                    thumb,
                    score,
                    transcoding: tr,
                    preset,
                    is_hls,
                    abr,
                });
            }
        }

        candidates.sort_by(|a, b| {
            (b.abr as u64, (b.score * 100.0) as u64).cmp(&(a.abr as u64, (a.score * 100.0) as u64))
        });

        for cand in candidates.into_iter().take(2) {
            let tr_api = cand
                .transcoding
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if tr_api.is_empty() {
                continue;
            }
            let Ok(tr_res) = self
                .http
                .get(tr_api)
                .query(&[("client_id", client_id.as_str())])
                .header("User-Agent", SC_UA)
                .timeout(Duration::from_millis(1200))
                .send()
                .await
            else {
                continue;
            };
            if !tr_res.status().is_success() {
                continue;
            }
            let Ok(tr_json) = tr_res.json::<Value>().await else {
                continue;
            };
            let Some(media_url) = tr_json
                .get("url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let fmt = if cand.is_hls {
                let Ok(m3u8_res) = self
                    .http
                    .get(media_url)
                    .header("User-Agent", SC_UA)
                    .timeout(Duration::from_millis(1200))
                    .send()
                    .await
                else {
                    continue;
                };
                if !m3u8_res.status().is_success() {
                    continue;
                }
                let Ok(m3u8_txt) = m3u8_res.text().await else {
                    continue;
                };
                let parsed = parse_hls_playlist_text(media_url, &m3u8_txt);
                if parsed.segment_urls.is_empty() {
                    continue;
                }
                AudioFormatInfo {
                    format_id: cand.preset,
                    ext: "m4a".to_string(),
                    acodec: "mp4a.40.2".to_string(),
                    abr: cand.abr,
                    asr: 44100,
                    filesize: 0,
                    filesize_approx: 0,
                    protocol: "m3u8_native".to_string(),
                    url: media_url.to_string(),
                    available_at: 0,
                    http_headers: HashMap::new(),
                    is_drc: false,
                    hls_segments: parsed.segment_urls,
                    hls_seg_durations: parsed.segment_durations,
                    hls_init_url: parsed.init_url,
                    hls_is_fmp4: parsed.is_fmp4,
                }
            } else {
                AudioFormatInfo {
                    format_id: "mp3".to_string(),
                    ext: "mp3".to_string(),
                    acodec: "mp3".to_string(),
                    abr: cand.abr,
                    asr: 44100,
                    filesize: 0,
                    filesize_approx: 0,
                    protocol: "https".to_string(),
                    url: media_url.to_string(),
                    available_at: 0,
                    http_headers: HashMap::new(),
                    is_drc: false,
                    hls_segments: Vec::new(),
                    hls_seg_durations: Vec::new(),
                    hls_init_url: None,
                    hls_is_fmp4: false,
                }
            };

            let quality_tier = if cand.abr >= 150.0 { 2 } else { 1 };
            return Some(RankedSourceCandidate {
                resolved_id: format!("sc_{}", cand.id),
                source_name: "soundcloud".to_string(),
                quality_tier,
                top_abr: cand.abr,
                match_score: cand.score,
                media: ExtractedMedia {
                    id: format!("sc_{}", cand.id),
                    title: cand.title,
                    artist: cand.artist,
                    album: String::new(),
                    duration: cand.dur_s,
                    thumbnail: cand.thumb,
                    audio_formats: vec![fmt],
                    client_used: "soundcloud".to_string(),
                },
            });
        }
        None
    }

    async fn search_innertube_alt_best(
        &self,
        innertube: &InnertubeClient,
        original_id: &str,
        preferred_codec: &str,
        query: &NormalizedTrackQuery,
    ) -> Option<RankedSourceCandidate> {
        let filter_and_sort = |candidates: Vec<crate::innertube::Track>| {
            let mut verified: Vec<(f64, crate::innertube::Track)> = candidates
                .into_iter()
                .filter(|t| loose_token_prefilter(query, &t.title, &t.artist))
                .filter_map(|t| {
                    let mut score = score_and_verify_match(
                        query,
                        &t.title,
                        &t.artist,
                        "",
                        t.duration_seconds,
                        true,
                    )?;
                    if t.kind == "song" {
                        score += 0.06;
                    }
                    Some((score, t))
                })
                .collect();
            verified.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            verified
        };

        let ytm_candidates = innertube
            .search_ytmusic_fallback_candidates(original_id, &query.search_query)
            .await;
        let mut verified = filter_and_sort(ytm_candidates);
        if verified.is_empty() {
            let all_candidates = innertube
                .search_fallback_candidates_raw(original_id, &query.search_query)
                .await;
            verified = filter_and_sort(all_candidates);
        }

        for (score, cand) in verified.into_iter().take(2) {
            if let Some(mut media) = innertube
                .try_fast_innertube_extract(&cand.id, preferred_codec)
                .await
            {
                let max_abr = media
                    .audio_formats
                    .iter()
                    .map(|f| f.abr)
                    .fold(0.0f64, f64::max);
                let tier = if max_abr >= 240.0 {
                    3
                } else if max_abr >= 150.0 {
                    2
                } else {
                    1
                };
                media.client_used = "innertube_alt".to_string();
                let rid = if media.id.is_empty() {
                    cand.id
                } else {
                    media.id.clone()
                };
                return Some(RankedSourceCandidate {
                    resolved_id: rid,
                    source_name: "innertube_alt".to_string(),
                    quality_tier: tier,
                    top_abr: max_abr,
                    match_score: score,
                    media,
                });
            }
        }
        None
    }

    async fn search_bandcamp_best(
        &self,
        query: &NormalizedTrackQuery,
    ) -> Option<RankedSourceCandidate> {
        let res = match self
            .http
            .get("https://bandcamp.com/api/fuzzysearch/1/app_autocomplete")
            .query(&[
                ("q", query.search_query.as_str()),
                ("param_with_results", "true"),
            ])
            .header("User-Agent", SC_UA)
            .timeout(Duration::from_millis(1400))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                self.mark_source_error("bandcamp");
                return None;
            }
        };
        if !res.status().is_success() {
            return None;
        }
        let json: Value = res.json().await.ok()?;
        let items = json.get("results")?.as_array()?;

        let mut picked: Vec<(u64, u64, &str)> = Vec::new();
        for item in items.iter().take(6) {
            let t = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if t != "t" && t != "a" {
                continue;
            }
            let band_id = item.get("band_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let item_id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            if band_id == 0 || item_id == 0 {
                continue;
            }
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let band = item.get("band_name").and_then(|v| v.as_str()).unwrap_or("");
            if !loose_token_prefilter(query, name, band) {
                continue;
            }
            if t == "t" {
                picked.insert(0, (band_id, item_id, "t"));
            } else {
                picked.push((band_id, item_id, "a"));
            }
        }

        for (band_id, item_id, tr_type) in picked.into_iter().take(2) {
            let Ok(det_res) = self
                .http
                .get("https://bandcamp.com/api/mobile/24/tralbum_details")
                .query(&[
                    ("band_id", band_id.to_string()),
                    ("tralbum_type", tr_type.to_string()),
                    ("tralbum_id", item_id.to_string()),
                ])
                .header("User-Agent", SC_UA)
                .timeout(Duration::from_millis(1400))
                .send()
                .await
            else {
                continue;
            };
            if !det_res.status().is_success() {
                continue;
            }
            let Ok(det) = det_res.json::<Value>().await else {
                continue;
            };
            let album_artist = det
                .get("tralbum_artist")
                .or_else(|| det.pointer("/band/name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let album_title = det.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let Some(tracks) = det.get("tracks").and_then(|v| v.as_array()) else {
                continue;
            };
            for tr in tracks {
                let Some(mp3_url) = tr
                    .pointer("/streaming_url/mp3-128")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| s.starts_with("http"))
                else {
                    continue;
                };
                let t_title = tr.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
                let dur_s = tr
                    .get("duration")
                    .and_then(|v| v.as_f64())
                    .map(|d| d.round() as u64)
                    .unwrap_or(0);
                let tid = tr
                    .get("track_id")
                    .or_else(|| tr.get("id"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(item_id);

                let Some(score) =
                    score_and_verify_match(query, t_title, album_artist, album_title, dur_s, true)
                else {
                    continue;
                };

                let fmt = AudioFormatInfo {
                    format_id: "mp3_128".to_string(),
                    ext: "mp3".to_string(),
                    acodec: "mp3".to_string(),
                    abr: 128.0,
                    asr: 44100,
                    filesize: 0,
                    filesize_approx: 0,
                    protocol: "https".to_string(),
                    url: mp3_url.to_string(),
                    available_at: 0,
                    http_headers: HashMap::new(),
                    is_drc: false,
                    hls_segments: Vec::new(),
                    hls_seg_durations: Vec::new(),
                    hls_init_url: None,
                    hls_is_fmp4: false,
                };
                return Some(RankedSourceCandidate {
                    resolved_id: format!("bc_{tid}"),
                    source_name: "bandcamp".to_string(),
                    quality_tier: 1,
                    top_abr: 128.0,
                    match_score: score,
                    media: ExtractedMedia {
                        id: format!("bc_{tid}"),
                        title: t_title.to_string(),
                        artist: album_artist.to_string(),
                        album: album_title.to_string(),
                        duration: dur_s,
                        thumbnail: String::new(),
                        audio_formats: vec![fmt],
                        client_used: "bandcamp".to_string(),
                    },
                });
            }
        }
        None
    }
}

fn pick_best_sc_transcoding(transcodings: &[Value]) -> Option<(&Value, String, bool, f64)> {
    let mut choices: Vec<(u8, &Value, String, bool, f64)> = Vec::new();
    for tr in transcodings {
        if tr.get("snipped").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let preset = tr.get("preset").and_then(|v| v.as_str()).unwrap_or("");
        let proto = tr
            .pointer("/format/protocol")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mime = tr
            .pointer("/format/mime_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if preset == "abr_sq" {
            continue;
        }
        if preset == "aac_160k" && proto == "hls" {
            choices.push((4, tr, "aac_160k".to_string(), true, 160.0));
        } else if proto == "progressive" && mime.contains("mpeg") {
            choices.push((3, tr, "mp3".to_string(), false, 128.0));
        } else if preset == "aac_96k" && proto == "hls" {
            choices.push((2, tr, "aac_96k".to_string(), true, 96.0));
        }
    }
    choices.sort_by(|a, b| b.0.cmp(&a.0));
    choices
        .into_iter()
        .next()
        .map(|(_, tr, preset, is_hls, abr)| (tr, preset, is_hls, abr))
}

/// Parses an HLS M3U8 playlist supporting ADTS, `#EXT-X-MAP:URI="..."` fMP4 segments, and `#EXTINF` durations.
pub fn parse_hls_playlist_text(playlist_url: &str, m3u8_text: &str) -> ParsedHlsPlaylist {
    static MAP_URI_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"#EXT-X-MAP:[^\r\n]*URI="([^"]+)""#).unwrap());

    let base_url = Url::parse(playlist_url).ok();
    let resolve_line = |raw: &str| -> Option<String> {
        let s = raw.trim();
        if s.starts_with("http://") || s.starts_with("https://") {
            Some(s.to_string())
        } else {
            base_url.as_ref()?.join(s).ok().map(|u| u.to_string())
        }
    };

    let init_url = MAP_URI_RE
        .captures(m3u8_text)
        .and_then(|c| c.get(1))
        .and_then(|m| resolve_line(m.as_str()));
    let is_fmp4 = init_url.is_some();

    let mut segment_urls = Vec::new();
    let mut segment_durations = Vec::new();
    let mut pending_dur = 0.0f64;

    for raw in m3u8_text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let secs_str = rest.split(',').next().unwrap_or("").trim();
            pending_dur = secs_str
                .parse::<f64>()
                .ok()
                .filter(|d| d.is_finite() && *d > 0.0)
                .unwrap_or(0.0);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(seg_url) = resolve_line(line) {
            segment_urls.push(seg_url);
            segment_durations.push(pending_dur);
            pending_dur = 0.0;
        }
    }

    ParsedHlsPlaylist {
        init_url,
        is_fmp4,
        segment_urls,
        segment_durations,
    }
}

fn compare_ranked_candidates(
    a: &RankedSourceCandidate,
    b: &RankedSourceCandidate,
    format_pref: &str,
) -> std::cmp::Ordering {
    if format_pref == "turbo" {
        let a_fast = a.top_abr >= 96.0 && a.top_abr <= 170.0;
        let b_fast = b.top_abr >= 96.0 && b.top_abr <= 170.0;
        if a_fast != b_fast {
            return b_fast.cmp(&a_fast);
        }
    }
    b.quality_tier
        .cmp(&a.quality_tier)
        .then_with(|| {
            b.top_abr
                .partial_cmp(&a.top_abr)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .then_with(|| {
            b.match_score
                .partial_cmp(&a.match_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

pub fn prepare_track_query(hint: &TrackHint) -> NormalizedTrackQuery {
    let raw_title_in = hint.title.as_deref().unwrap_or("").trim().to_string();
    let raw_artist_in = hint.artist.as_deref().unwrap_or("").trim().to_string();

    let cleaned_artist_in = clean_channel_artist(&raw_artist_in);
    let mut title_stage = strip_title_noise(&raw_title_in);

    let (parsed_artist, parsed_title) =
        split_artist_title_if_needed(&title_stage, &cleaned_artist_in);
    let final_artist_raw = if parsed_artist.is_empty() {
        cleaned_artist_in
    } else if cleaned_artist_in.is_empty() || is_generic_channel(&cleaned_artist_in) {
        parsed_artist
    } else {
        cleaned_artist_in
    };
    title_stage = parsed_title;

    let (core_title, featured) = extract_featured_and_core_title(&title_stage);
    let core_clean = strip_title_noise(&core_title);
    let title_tokens = tokenize_normalized(&core_clean);

    let mut artist_parts = split_artist_names_loose(&final_artist_raw);
    for f in featured {
        artist_parts.push(f);
    }
    let artist_phrase = fold_to_ascii_lower(artist_parts.first().map(String::as_str).unwrap_or(""));
    let mut artist_tokens = Vec::new();
    let mut seen_a = HashSet::new();
    for part in &artist_parts {
        for tok in tokenize_normalized(part) {
            if seen_a.insert(tok.clone()) {
                artist_tokens.push(tok);
            }
        }
    }

    let variants = extract_variant_flags(&raw_title_in);
    let search_query = if final_artist_raw.is_empty() {
        core_clean.clone()
    } else {
        let primary = artist_parts.first().map(String::as_str).unwrap_or(&final_artist_raw);
        let core_fold = fold_to_ascii_lower(&core_clean);
        let prim_fold = fold_to_ascii_lower(primary);
        if !prim_fold.is_empty() && core_fold.contains(&prim_fold) {
            core_clean.clone()
        } else {
            format!("{primary} {core_clean}")
        }
    };

    NormalizedTrackQuery {
        raw_title: raw_title_in,
        raw_artist: raw_artist_in,
        search_query,
        core_title: core_clean,
        title_tokens,
        artist_phrase,
        artist_tokens,
        variants,
        duration_seconds: hint.duration_seconds.unwrap_or(0),
    }
}

pub fn score_and_verify_match(
    query: &NormalizedTrackQuery,
    cand_title: &str,
    cand_artist: &str,
    cand_tags: &str,
    cand_duration_secs: u64,
    allow_artist_in_title: bool,
) -> Option<f64> {
    if query.title_tokens.is_empty() {
        return None;
    }

    // Strict duration guard first (zero string allocations when duration mismatches)
    if query.duration_seconds >= 45 && cand_duration_secs > 0 && cand_duration_secs < 35 {
        return None;
    }
    let dur_bonus = if query.duration_seconds >= 30 && cand_duration_secs > 0 {
        let diff = query.duration_seconds.abs_diff(cand_duration_secs);
        let max_diff = ((query.duration_seconds as f64) * 0.06)
            .round()
            .max(10.0)
            .min(24.0) as u64;
        if diff > max_diff {
            return None;
        }
        0.15 * (1.0 - (diff as f64 / (max_diff as f64 + 1.0)))
    } else {
        0.0
    };

    let cand_artist_clean = clean_channel_artist(cand_artist);
    let artist_fold = fold_to_ascii_lower(&cand_artist_clean);
    if (!query.variants.karaoke && artist_fold.contains("karaoke"))
        || (!query.variants.tribute && artist_fold.contains("tribute"))
        || (!query.variants.cover && artist_fold.contains("cover"))
    {
        return None;
    }

    let cand_variants = extract_variant_flags_multi(&[cand_title, cand_tags]);
    if !variants_compatible(&query.variants, &cand_variants) {
        return None;
    }

    let cand_title_stripped = strip_title_noise(cand_title);
    let (cand_core, cand_feats) = extract_featured_and_core_title(&cand_title_stripped);
    let (cand_title_part, cand_title_artist_prefix) =
        split_cand_artist_prefix(&cand_core, query, allow_artist_in_title);

    let sim_direct = compute_token_f1(&query.title_tokens, &tokenize_normalized(&cand_core));
    let sim_split = compute_token_f1(&query.title_tokens, &tokenize_normalized(&cand_title_part));
    let title_sim = sim_direct.max(sim_split);

    let min_title_sim = if query.duration_seconds == 0 || cand_duration_secs == 0 {
        0.84
    } else {
        0.72
    };
    if title_sim < min_title_sim {
        return None;
    }

    let artist_score = if query.artist_tokens.is_empty() {
        0.8
    } else {
        let mut combined_cand_artist_tokens = tokenize_normalized(&cand_artist_clean);
        for f in cand_feats {
            combined_cand_artist_tokens.extend(tokenize_normalized(&f));
        }
        let direct_cov = compute_token_recall(&query.artist_tokens, &combined_cand_artist_tokens);
        if allow_artist_in_title {
            let mut with_prefix = combined_cand_artist_tokens.clone();
            with_prefix.extend(tokenize_normalized(&cand_title_artist_prefix));
            with_prefix.extend(tokenize_normalized(&cand_core));
            let title_cov = compute_token_recall(&query.artist_tokens, &with_prefix);
            let combined_cov = direct_cov.max(title_cov * 0.92);
            if combined_cov < 0.50 {
                return None;
            }
            combined_cov
        } else {
            if direct_cov < 0.50 {
                return None;
            }
            direct_cov
        }
    };

    let phrase_bonus = if !query.core_title.is_empty()
        && fold_to_ascii_lower(&cand_title_part) == fold_to_ascii_lower(&query.core_title)
    {
        0.08
    } else {
        0.0
    };

    let score = (title_sim * 0.58) + (artist_score * 0.27) + dur_bonus + phrase_bonus;
    if score >= 0.72 {
        Some(score)
    } else {
        None
    }
}

fn split_cand_artist_prefix(
    cand_core: &str,
    query: &NormalizedTrackQuery,
    allow_prefix: bool,
) -> (String, String) {
    if !allow_prefix || query.artist_tokens.is_empty() {
        return (cand_core.to_string(), String::new());
    }
    for sep in [" - ", " – ", " — ", " | "] {
        if let Some((left, right)) = cand_core.split_once(sep) {
            let left_tokens = tokenize_normalized(left);
            if !left_tokens.is_empty() && compute_token_recall(&query.artist_tokens, &left_tokens) >= 0.50 {
                return (right.trim().to_string(), left.trim().to_string());
            }
        }
    }
    (cand_core.to_string(), String::new())
}

fn loose_token_prefilter(query: &NormalizedTrackQuery, title: &str, artist: &str) -> bool {
    if query.title_tokens.is_empty() {
        return true;
    }
    let folded_title = fold_to_ascii_lower(title);
    let folded_artist = if artist.is_empty() {
        String::new()
    } else {
        fold_to_ascii_lower(artist)
    };
    let mut matched = 0usize;
    let needed = query.title_tokens.len().div_ceil(2);
    for tok in &query.title_tokens {
        let in_title = folded_title
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == tok.as_str());
        let in_artist = !in_title
            && !folded_artist.is_empty()
            && folded_artist
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w == tok.as_str());
        if in_title || in_artist {
            matched += 1;
            if matched >= needed {
                return true;
            }
        }
    }
    false
}

fn variants_compatible(target: &VariantFlags, cand: &VariantFlags) -> bool {
    let disallowed = [
        (!target.remix && cand.remix),
        (!target.live && cand.live),
        (!target.acoustic && cand.acoustic),
        (!target.cover && cand.cover),
        (!target.karaoke && cand.karaoke),
        (!target.instrumental && cand.instrumental),
        (!target.slowed && cand.slowed),
        (!target.sped_up && cand.sped_up),
        (!target.nightcore && cand.nightcore),
        (!target.eight_d && cand.eight_d),
        (!target.mashup && cand.mashup),
        (!target.bass_boosted && cand.bass_boosted),
        (!target.tribute && cand.tribute),
        (!target.lofi && cand.lofi),
        (!target.piano && cand.piano),
        (!target.orchestral && cand.orchestral),
    ];
    if disallowed.into_iter().any(|bad| bad) {
        return false;
    }
    if target.remix && !cand.remix {
        return false;
    }
    if target.live && !cand.live {
        return false;
    }
    if target.acoustic && !cand.acoustic {
        return false;
    }
    if target.instrumental && !cand.instrumental {
        return false;
    }
    true
}

pub fn extract_variant_flags(raw: &str) -> VariantFlags {
    extract_variant_flags_multi(&[raw])
}

fn extract_variant_flags_multi(parts: &[&str]) -> VariantFlags {
    let mut flags = VariantFlags::default();
    for &raw in parts {
        if raw.trim().is_empty() {
            continue;
        }
        let folded = fold_to_ascii_lower(raw);
        let words: HashSet<&str> = folded
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();

        flags.remix |= words.contains("remix")
            || words.contains("remixed")
            || words.contains("bootleg")
            || words.contains("rework");
        flags.live |=
            words.contains("live") || words.contains("unplugged") || folded.contains("live at ");
        flags.acoustic |= words.contains("acoustic");
        flags.cover |= words.contains("cover") || words.contains("covered");
        flags.karaoke |= words.contains("karaoke") || words.contains("karafun");
        flags.instrumental |= words.contains("instrumental") || words.contains("playback");
        flags.slowed |= words.contains("slowed") || folded.contains("slow + reverb");
        flags.sped_up |= words.contains("sped")
            || folded.contains("sped up")
            || folded.contains("speed up");
        flags.nightcore |= words.contains("nightcore");
        flags.eight_d |= words.contains("8d") || folded.contains("8d audio");
        flags.mashup |= words.contains("mashup");
        flags.bass_boosted |=
            folded.contains("bass boosted") || words.contains("bassboosted");
        flags.tribute |= words.contains("tribute");
        flags.lofi |=
            words.contains("lofi") || folded.contains("lo fi") || folded.contains("lo-fi");
        flags.piano |= words.contains("piano")
            && (folded.contains("piano ver")
                || folded.contains("piano cover")
                || words.contains("solo"));
        flags.orchestral |= words.contains("orchestral") || words.contains("symphonic");
    }
    flags
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn strip_title_noise(raw: &str) -> String {
    static BRACKET_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(\[[^\]]*\]|\([^\)]*\))").unwrap());
    static TRAILING_NOISE_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)\s*[-|•/]\s*(official\s*(music\s*)?(video|audio|mv|m/v|lyric\s*video|visualizer)|lyrics?|m/v|mv|4k(\s+remaster(ed)?)?|hd)\s*$").unwrap()
    });
    static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s{2,}").unwrap());

    const NOISE_HINTS: &[&str] = &[
        "official",
        "music video",
        "lyric video",
        "lyrics",
        "lyric",
        "visualizer",
        "visualiser",
        "audio",
        "video",
        "4k",
        "8k",
        "uhd",
        "hd",
        "remaster",
        "remastered",
        "vietsub",
        "engsub",
        "full mv",
        "m/v",
        "explicit",
        "clean",
        "topic",
        "teaser",
        "trailer",
        "color coded",
        "prod.",
    ];

    let stripped_brackets: std::borrow::Cow<'_, str> = if raw.contains('(') || raw.contains('[') {
        BRACKET_RE.replace_all(raw, |caps: &regex::Captures| {
            let seg = caps.get(0).map(|m| m.as_str()).unwrap_or("");
            let lower = seg.to_ascii_lowercase();
            if (lower.contains("remix")
                || lower.contains("live")
                || lower.contains("acoustic")
                || lower.contains("cover")
                || lower.contains("slowed")
                || lower.contains("sped")
                || lower.contains("nightcore")
                || lower.contains("instrumental")
                || lower.contains("karaoke")
                || lower.contains("feat")
                || lower.contains("ft."))
                && !lower.contains("official")
                && !lower.contains("music video")
                && !lower.contains("lyric")
            {
                seg.to_string()
            } else if NOISE_HINTS.iter().any(|h| lower.contains(h)) {
                String::new()
            } else {
                seg.to_string()
            }
        })
    } else {
        std::borrow::Cow::Borrowed(raw)
    };

    let no_tail: std::borrow::Cow<'_, str> =
        if stripped_brackets.contains(['-', '|', '•', '/']) {
            TRAILING_NOISE_RE.replace_all(&stripped_brackets, "")
        } else {
            stripped_brackets
        };
    let trimmed = no_tail.trim();
    if trimmed.contains("  ") || trimmed.contains('\t') {
        WS_RE
            .replace_all(trimmed, " ")
            .trim_matches(|c: char| c == '-' || c == '|' || c == ' ')
            .to_string()
    } else {
        trimmed
            .trim_matches(|c: char| c == '-' || c == '|' || c == ' ')
            .to_string()
    }
}

fn clean_channel_artist(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [" - Topic", " – Topic", " VEVO", "VEVO", " Official", " Music"] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            if !prefix.trim().is_empty() {
                s = prefix.trim().to_string();
            }
        }
    }
    s
}

fn is_generic_channel(artist: &str) -> bool {
    let lower = fold_to_ascii_lower(artist);
    matches!(
        lower.as_str(),
        "" | "unknown" | "unknown artist" | "various artists" | "youtube" | "music" | "topic"
    ) || lower.contains("lyrics")
        || lower.contains("chill")
}

fn split_artist_title_if_needed(clean_title: &str, artist_hint: &str) -> (String, String) {
    let artist_hint_tokens = tokenize_normalized(artist_hint);
    for sep in [" - ", " – ", " — ", " | "] {
        if let Some((left, right)) = clean_title.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if l.is_empty() || r.is_empty() {
                continue;
            }
            if artist_hint_tokens.is_empty() || is_generic_channel(artist_hint) {
                return (l.to_string(), r.to_string());
            }
            let l_toks = tokenize_normalized(l);
            if compute_token_recall(&artist_hint_tokens, &l_toks) >= 0.5
                || compute_token_recall(&l_toks, &artist_hint_tokens) >= 0.5
            {
                return (l.to_string(), r.to_string());
            }
        }
    }
    (String::new(), clean_title.to_string())
}

fn extract_featured_and_core_title(title: &str) -> (String, Vec<String>) {
    static FEAT_BRACKET_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)[\(\[]\s*(?:feat|ft|with)\.?\s+([^\)\]]+)[\)\]]").unwrap());
    static FEAT_INLINE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)\s+(?:feat|ft)\.?\s+(.+)$").unwrap());

    let mut feats = Vec::new();
    let stage1: std::borrow::Cow<'_, str> = if title.contains('(') || title.contains('[') {
        FEAT_BRACKET_RE.replace_all(title, |caps: &regex::Captures| {
            if let Some(m) = caps.get(1) {
                feats.push(m.as_str().trim().to_string());
            }
            String::new()
        })
    } else {
        std::borrow::Cow::Borrowed(title)
    };
    let trimmed1 = stage1.trim();
    let stage2: std::borrow::Cow<'_, str> =
        if contains_ascii_ci(trimmed1, "feat") || contains_ascii_ci(trimmed1, "ft") {
            FEAT_INLINE_RE.replace_all(trimmed1, |caps: &regex::Captures| {
                if let Some(m) = caps.get(1) {
                    feats.push(m.as_str().trim().to_string());
                }
                String::new()
            })
        } else {
            std::borrow::Cow::Borrowed(trimmed1)
        };
    (stage2.trim().to_string(), feats)
}

fn split_artist_names_loose(raw: &str) -> Vec<String> {
    static SPLIT_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)\s*(?:,|;|&|\s+x\s+|\s+feat\.?\s+|\s+ft\.?\s+)\s*").unwrap());
    SPLIT_RE
        .split(raw)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn compute_token_recall(target: &[String], cand: &[String]) -> f64 {
    if target.is_empty() {
        return 1.0;
    }
    if cand.is_empty() {
        return 0.0;
    }
    let set: HashSet<&str> = cand.iter().map(String::as_str).collect();
    let hits = target.iter().filter(|t| set.contains(t.as_str())).count();
    hits as f64 / target.len() as f64
}

fn compute_token_f1(target: &[String], cand: &[String]) -> f64 {
    if target.is_empty() || cand.is_empty() {
        return 0.0;
    }
    let set_t: HashSet<&str> = target.iter().map(String::as_str).collect();
    let set_c: HashSet<&str> = cand.iter().map(String::as_str).collect();
    let hits = set_t.iter().filter(|t| set_c.contains(*t)).count();
    if hits == 0 {
        return 0.0;
    }
    let recall = hits as f64 / set_t.len() as f64;
    let prec = hits as f64 / set_c.len() as f64;
    (2.0 * recall * prec) / (recall + prec)
}

pub fn tokenize_normalized(s: &str) -> Vec<String> {
    let folded = fold_to_ascii_lower(s);
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Maps Latin/Vietnamese diacritics to lowercase ASCII while keeping CJK/Cyrillic lowercase intact.
pub fn fold_to_ascii_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        for lc in ch.to_lowercase() {
            out.push(fold_char(lc));
        }
    }
    out
}

fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ'
        | 'ẩ' | 'ẫ' | 'ậ' | 'ä' | 'å' => 'a',
        'đ' => 'd',
        'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' | 'ë' => 'e',
        'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ'
        | 'ở' | 'ỡ' | 'ợ' | 'ö' | 'ø' => 'o',
        'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' | 'û' | 'ü' => 'u',
        'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' | 'ÿ' => 'y',
        'ç' | 'ć' | 'č' => 'c',
        'ñ' | 'ń' => 'n',
        'š' | 'ś' | 'ş' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        _ => c,
    }
}

fn sanitize_lucene_terms(s: &str) -> String {
    let all = tokenize_normalized(s);
    let filtered: Vec<String> = all
        .iter()
        .filter(|t| {
            t.len() >= 2
                && !matches!(
                    t.as_str(),
                    "of" | "the" | "and" | "in" | "on" | "at" | "to" | "for" | "by"
                )
        })
        .take(5)
        .cloned()
        .collect();
    if filtered.is_empty() {
        all.into_iter().filter(|t| t.len() >= 2).take(5).collect::<Vec<_>>().join(" ")
    } else {
        filtered.join(" ")
    }
}

fn parse_archive_duration(val: Option<&Value>) -> u64 {
    match val {
        Some(Value::Number(n)) => n.as_f64().map(|f| f.round() as u64).unwrap_or(0),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(secs) = trimmed.parse::<f64>() {
                return secs.round() as u64;
            }
            if trimmed.contains(':') {
                let parts: Vec<u64> = trimmed
                    .split(':')
                    .filter_map(|p| p.trim().parse::<u64>().ok())
                    .collect();
                match parts.as_slice() {
                    [m, sec] => m * 60 + sec,
                    [h, m, sec] => h * 3600 + m * 60 + sec,
                    _ => 0,
                }
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn now_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_vietnamese_and_splits_music_video_titles() {
        let hint = TrackHint {
            title: Some("SƠN TÙNG M-TP | CHÚNG TA CỦA HIỆN TẠI | OFFICIAL MUSIC VIDEO".to_string()),
            artist: Some("Sơn Tùng M-TP Official".to_string()),
            duration_seconds: Some(301),
        };
        let q = prepare_track_query(&hint);
        assert_eq!(fold_to_ascii_lower(&q.core_title), "chung ta cua hien tai");
        assert!(q.artist_tokens.contains(&"son".to_string()));
        assert!(q.artist_tokens.contains(&"tung".to_string()));

        // Clean studio candidate passes tightly
        let ok = score_and_verify_match(
            &q,
            "Chúng Ta Của Hiện Tại",
            "Sơn Tùng M-TP",
            "",
            300,
            true,
        );
        assert!(ok.is_some());

        // Reject 30s preview snippet
        assert!(score_and_verify_match(&q, "Chúng Ta Của Hiện Tại", "Sơn Tùng M-TP", "", 30, true).is_none());

        // Reject Cover / Slowed / Karaoke / Remix when target is original studio track
        assert!(
            score_and_verify_match(
                &q,
                "Chúng Ta Của Hiện Tại (Lofi Slowed Remix)",
                "Sơn Tùng M-TP",
                "",
                301,
                true,
            )
            .is_none()
        );
        assert!(
            score_and_verify_match(&q, "Chúng Ta Của Hiện Tại (Cover)", "Random", "", 301, true)
                .is_none()
        );
    }

    #[test]
    fn enforces_remix_and_artist_strictness() {
        let hint = TrackHint {
            title: Some("Faded (Slushii Remix)".to_string()),
            artist: Some("Alan Walker - Topic".to_string()),
            duration_seconds: Some(212),
        };
        let q = prepare_track_query(&hint);
        assert!(q.variants.remix);

        // Matching remix passes
        assert!(score_and_verify_match(&q, "Faded (SLUSHII Remix)", "Alan Walker", "", 212, true).is_some());
        // Unremixed version rejected when target specifically wants Remix
        assert!(score_and_verify_match(&q, "Faded", "Alan Walker", "", 212, true).is_none());
        // Wrong artist rejected even with same title
        assert!(
            score_and_verify_match(&q, "Faded (Remix)", "Someone Else", "", 212, false).is_none()
        );
    }

    #[test]
    fn parses_soundcloud_ext_x_map_fmp4_playlist() {
        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:10
#EXT-X-MAP:URI=\"https://cdn.example.com/init.mp4?tok=1\"
#EXTINF:10.0,
https://cdn.example.com/data000.m4s?tok=1
#EXTINF:9.5,
data001.m4s?tok=1
";
        let parsed = parse_hls_playlist_text("https://cdn.example.com/list.m3u8", m3u8);
        assert!(parsed.is_fmp4);
        assert_eq!(
            parsed.init_url.as_deref(),
            Some("https://cdn.example.com/init.mp4?tok=1")
        );
        assert_eq!(
            parsed.segment_urls,
            vec![
                "https://cdn.example.com/data000.m4s?tok=1".to_string(),
                "https://cdn.example.com/data001.m4s?tok=1".to_string(),
            ]
        );
        assert_eq!(parsed.segment_durations, vec![10.0, 9.5]);
    }

    #[test]
    fn ranks_lossless_and_high_quality_sources_properly() {
        let mk_cand = |name: &str, tier: u8, abr: f64, score: f64| RankedSourceCandidate {
            resolved_id: format!("{name}_id"),
            source_name: name.to_string(),
            quality_tier: tier,
            top_abr: abr,
            match_score: score,
            media: ExtractedMedia {
                id: format!("{name}_id"),
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                album: String::new(),
                duration: 200,
                thumbnail: String::new(),
                audio_formats: Vec::new(),
                client_used: name.to_string(),
            },
        };
        let mut cands = vec![
            mk_cand("bandcamp", 1, 128.0, 0.95),
            mk_cand("soundcloud", 2, 160.0, 0.92),
            mk_cand("audius", 3, 320.0, 0.90),
            mk_cand("archive", 4, 950.0, 0.88),
        ];
        cands.sort_by(|a, b| compare_ranked_candidates(a, b, "aac"));
        assert_eq!(cands[0].source_name, "archive");
        assert_eq!(cands[1].source_name, "audius");
        assert_eq!(cands[2].source_name, "soundcloud");
        assert_eq!(cands[3].source_name, "bandcamp");

        // Turbo mode prefers crisp ~128-160kbps over giant lossless downloads
        cands.sort_by(|a, b| compare_ranked_candidates(a, b, "turbo"));
        assert_eq!(cands[0].source_name, "soundcloud");
    }
}
