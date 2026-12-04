use crate::cache::{ClearCacheStats, DiskCacheStats, DiskLRUCache};
use crate::config::{
    configure_background_command, is_allowed_artwork_url, AppConfig, MAX_MP3_CACHE_BYTES,
};
use crate::stream::{now_ms, sanitize_token, ResolvedAudio, StreamError, StreamPipeline};
use crate::innertube::TrackHint;
use crate::updater::SidecarManager;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::redirect::Policy;
use reqwest::Client;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::time::timeout;

#[derive(Debug, Clone)]
pub struct Mp3RequestParams {
    pub video_id: String,
    pub bitrate: u16,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub thumbnail: Option<String>,
}

struct InflightMp3Guard<'a> {
    map: &'a StdMutex<HashMap<String, broadcast::Sender<Result<(PathBuf, ResolvedAudio), String>>>>,
    key: String,
    done: bool,
}

impl<'a> InflightMp3Guard<'a> {
    fn complete(mut self, res: &Result<(PathBuf, ResolvedAudio), String>) {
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

impl Drop for InflightMp3Guard<'_> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
        }
    }
}

pub struct Mp3Pipeline {
    cfg: Arc<AppConfig>,
    sidecars: Arc<SidecarManager>,
    stream_pipeline: Arc<StreamPipeline>,
    http: Client,
    mp3_disk_cache: Arc<DiskLRUCache>,
    inflight_conversions: StdMutex<HashMap<String, broadcast::Sender<Result<(PathBuf, ResolvedAudio), String>>>>,
}

impl Mp3Pipeline {
    pub fn new(
        cfg: Arc<AppConfig>,
        sidecars: Arc<SidecarManager>,
        stream_pipeline: Arc<StreamPipeline>,
    ) -> Arc<Self> {
        let http = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_else(|_| Client::new());

        let mp3_disk_cache = Arc::new(DiskLRUCache::new(
            cfg.mp3_cache_dir.clone(),
            MAX_MP3_CACHE_BYTES,
        ));

        Arc::new(Self {
            cfg,
            sidecars,
            stream_pipeline,
            http,
            mp3_disk_cache,
            inflight_conversions: StdMutex::new(HashMap::new()),
        })
    }

    pub async fn build_mp3_file(
        self: &Arc<Self>,
        params: &Mp3RequestParams,
    ) -> Result<(PathBuf, ResolvedAudio, String), StreamError> {
        let safe_bitrate = normalize_bitrate(Some(params.bitrate));
        let mut candidate_ids = vec![sanitize_token(&params.video_id, "track")];
        if let Some(fb) = self.stream_pipeline.fallback_id_for(&params.video_id) {
            let safe_fb = sanitize_token(&fb, "track");
            if !candidate_ids.contains(&safe_fb) {
                candidate_ids.push(safe_fb);
            }
        }
        for cand_id in &candidate_ids {
            let cached_mp3 = self
                .mp3_disk_cache
                .file_path(&format!("{cand_id}_{safe_bitrate}.mp3"));
            if std::fs::metadata(&cached_mp3).map(|m| m.len() > 0).unwrap_or(false) {
                self.mp3_disk_cache.touch(&cached_mp3).await;
                let cached_resolved = ResolvedAudio {
                    original_id: params.video_id.clone(),
                    resolved_id: cand_id.clone(),
                    used_fallback: *cand_id != candidate_ids[0],
                    title: params.title.clone().unwrap_or_default(),
                    artist: params.artist.clone().unwrap_or_default(),
                    album: params.album.clone().unwrap_or_default(),
                    duration: 0,
                    thumbnail: params.thumbnail.clone().unwrap_or_default(),
                    format_id: String::new(),
                    ext: "mp3".to_string(),
                    acodec: "mp3".to_string(),
                    abr: u64::from(safe_bitrate),
                    asr: 44100,
                    mime_type: "audio/mpeg".to_string(),
                    total_size: 0,
                    url: String::new(),
                    headers: HashMap::new(),
                    available_at_ms: 0,
                    expires_at_ms: 0,
                    cache_filename: String::new(),
                    hls: None,
                    client_used: String::new(),
                };
                let filename = build_mp3_filename(params, &cached_resolved);
                return Ok((cached_mp3, cached_resolved, filename));
            }
        }

        let Some(ffmpeg_path) = self.sidecars.binaries.read().await.ffmpeg_path.clone() else {
            return Err(StreamError::internal(
                "Audio converter is not ready yet",
            ));
        };

        let hint = TrackHint {
            title: params.title.clone(),
            artist: params.artist.clone(),
            duration_seconds: None,
        };

        let (source_path, resolved, is_temp) = self
            .stream_pipeline
            .ensure_audio_file_for_mp3(&params.video_id, &hint)
            .await?;

        let safe_id = sanitize_token(
            if resolved.resolved_id.is_empty() {
                &params.video_id
            } else {
                &resolved.resolved_id
            },
            "track",
        );
        let cache_key = format!("{safe_id}_{safe_bitrate}");
        let final_mp3_path = self.mp3_disk_cache.file_path(&format!("{cache_key}.mp3"));

        if final_mp3_path.exists() {
            if is_temp {
                let _ = tokio::fs::remove_file(&source_path).await;
            }
            self.mp3_disk_cache.touch(&final_mp3_path).await;
            let filename = build_mp3_filename(params, &resolved);
            return Ok((final_mp3_path, resolved, filename));
        }

        let mut rx_opt = None;
        {
            let mut guard = self
                .inflight_conversions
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
            if is_temp {
                let _ = tokio::fs::remove_file(&source_path).await;
            }
            let (path, res_info) = rx
                .recv()
                .await
                .map_err(|_| StreamError::internal("MP3 conversion waiter dropped"))?
                .map_err(StreamError::internal)?;
            let filename = build_mp3_filename(params, &res_info);
            return Ok((path, res_info, filename));
        }

        let inflight_guard = InflightMp3Guard {
            map: &self.inflight_conversions,
            key: cache_key.clone(),
            done: false,
        };

        let job_res: Result<(PathBuf, ResolvedAudio), String> = async {
            let part_path = PathBuf::from(format!("{}.{}.part", final_mp3_path.display(), now_ms()));
            let candidate_thumb = params
                .thumbnail
                .as_deref()
                .filter(|u| is_allowed_artwork_url(u))
                .map(str::to_string)
                .or_else(|| {
                    let t = resolved.thumbnail.as_str();
                    if is_allowed_artwork_url(t) {
                        Some(t.to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| {
                    format!(
                        "https://i.ytimg.com/vi/{}/hqdefault.jpg",
                        crate::stream::sanitize_token(&params.video_id, &safe_id)
                    )
                });

            let cover_path = self
                .fetch_cover_image(&candidate_thumb, self.mp3_disk_cache.dir_path(), &cache_key)
                .await;

            let meta_title = params
                .title
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if resolved.title.is_empty() {
                    "Unknown Title"
                } else {
                    &resolved.title
                });
            let meta_artist = params
                .artist
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if resolved.artist.is_empty() {
                    "Unknown Artist"
                } else {
                    &resolved.artist
                });
            let meta_album = params
                .album
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if resolved.album.is_empty() {
                    "MyMuse"
                } else {
                    &resolved.album
                });

            let conv_res = run_ffmpeg_to_mp3(
                &ffmpeg_path,
                &source_path,
                cover_path.as_deref(),
                &part_path,
                safe_bitrate,
                meta_title,
                meta_artist,
                meta_album,
            )
            .await;

            let final_res = match conv_res {
                Ok(()) => {
                    tokio::fs::rename(&part_path, &final_mp3_path)
                        .await
                        .map_err(|e| format!("MP3 rename failed: {e}"))?;
                    Ok((final_mp3_path.clone(), resolved.clone()))
                }
                Err(err) => {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    if cover_path.is_some() {
                        match run_ffmpeg_to_mp3(
                            &ffmpeg_path,
                            &source_path,
                            None,
                            &part_path,
                            safe_bitrate,
                            meta_title,
                            meta_artist,
                            meta_album,
                        )
                        .await
                        {
                            Ok(()) => {
                                if let Err(e) = tokio::fs::rename(&part_path, &final_mp3_path).await {
                                    let _ = tokio::fs::remove_file(&part_path).await;
                                    Err(format!("MP3 rename failed: {e}"))
                                } else {
                                    Ok((final_mp3_path.clone(), resolved.clone()))
                                }
                            }
                            Err(retry_err) => {
                                let _ = tokio::fs::remove_file(&part_path).await;
                                Err(retry_err)
                            }
                        }
                    } else {
                        Err(err)
                    }
                }
            };

            if let Some(cp) = cover_path {
                let _ = tokio::fs::remove_file(cp).await;
            }
            if is_temp {
                let _ = tokio::fs::remove_file(&source_path).await;
            }
            if final_res.is_ok() {
                let cache = self.mp3_disk_cache.clone();
                tokio::spawn(async move { cache.prune_if_needed().await });
            }
            final_res
        }
        .await;

        inflight_guard.complete(&job_res);

        let (mp3_path, res_info) = job_res.map_err(StreamError::internal)?;
        let filename = build_mp3_filename(params, &res_info);
        Ok((mp3_path, res_info, filename))
    }

    pub async fn download_mp3_response(
        self: &Arc<Self>,
        params: &Mp3RequestParams,
    ) -> Result<Response, StreamError> {
        let (mp3_path, _resolved, utf8_filename) = self.build_mp3_file(params).await?;
        let meta = tokio::fs::metadata(&mp3_path)
            .await
            .map_err(|e| StreamError::internal(format!("MP3 stat failed: {e}")))?;

        let base_no_ext = utf8_filename.strip_suffix(".mp3").unwrap_or(&utf8_filename);
        let ascii_filename = format!("{}.mp3", ascii_fallback_filename(base_no_ext));
        let encoded_utf8 = utf8_percent_encode(&utf8_filename, NON_ALPHANUMERIC).to_string();

        let file = tokio::fs::File::open(&mp3_path)
            .await
            .map_err(|e| StreamError::internal(format!("MP3 open failed: {e}")))?;
        let reader = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024);

        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str("audio/mpeg") {
            headers.insert(header::CONTENT_TYPE, v);
        }
        if let Ok(v) = HeaderValue::from_str(&meta.len().to_string()) {
            headers.insert(header::CONTENT_LENGTH, v);
        }
        if let Ok(v) = HeaderValue::from_str(&format!(
            "attachment; filename=\"{ascii_filename}\"; filename*=UTF-8''{encoded_utf8}"
        )) {
            headers.insert(header::CONTENT_DISPOSITION, v);
        }
        if let Ok(v) = HeaderValue::from_str(&format!("{}k", normalize_bitrate(Some(params.bitrate)))) {
            headers.insert(header::HeaderName::from_static("x-mymuse-mp3-bitrate"), v);
        }

        Ok((StatusCode::OK, headers, Body::from_stream(reader)).into_response())
    }

    /// Saves the MP3 directly into the user's Downloads directory (for native desktop experience).
    pub async fn save_mp3_to_downloads(
        self: &Arc<Self>,
        params: &Mp3RequestParams,
    ) -> Result<PathBuf, String> {
        let (mp3_path, _resolved, filename) = self
            .build_mp3_file(params)
            .await
            .map_err(|e| e.message)?;

        let base_dir = self
            .cfg
            .downloads_dir
            .clone()
            .or_else(dirs::download_dir)
            .ok_or_else(|| "Downloads folder not found".to_string())?;
        let target_dir = base_dir.join("MyMuse");
        tokio::fs::create_dir_all(&target_dir)
            .await
            .map_err(|e| format!("Could not create save folder: {e}"))?;

        let dest = unique_dest_path(&target_dir, &filename);
        tokio::fs::copy(&mp3_path, &dest)
            .await
            .map_err(|e| format!("Could not save MP3: {e}"))?;
        Ok(dest)
    }

    async fn fetch_cover_image(
        &self,
        thumbnail_url: &str,
        temp_dir: &Path,
        key: &str,
    ) -> Option<PathBuf> {
        if !is_allowed_artwork_url(thumbnail_url) {
            return None;
        }
        let res = self.http.get(thumbnail_url).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let ctype = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ctype.starts_with("image/") || ctype.contains("svg") {
            return None;
        }
        let bytes = res.bytes().await.ok()?;
        if bytes.len() < 100 || bytes.len() > 5 * 1024 * 1024 {
            return None;
        }
        let cover_path = temp_dir.join(format!("cover_{key}_{}.img", now_ms()));
        tokio::fs::write(&cover_path, &bytes).await.ok()?;
        Some(cover_path)
    }

    pub async fn clear_mp3_cache(&self) -> ClearCacheStats {
        self.mp3_disk_cache.clear_all(&HashSet::new()).await
    }

    pub async fn get_stats(&self) -> DiskCacheStats {
        self.mp3_disk_cache.get_stats().await
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_to_mp3(
    ffmpeg_path: &Path,
    source_path: &Path,
    cover_path: Option<&Path>,
    output_part_path: &Path,
    bitrate: u16,
    title: &str,
    artist: &str,
    album: &str,
) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(ffmpeg_path);
    cmd.kill_on_drop(true);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-threads", "2", "-i"])
        .arg(source_path);

    if let Some(cp) = cover_path {
        cmd.arg("-i").arg(cp);
    }

    cmd.args(["-map", "0:a:0"]);
    if cover_path.is_some() {
        cmd.args([
            "-map",
            "1:v:0",
            "-c:v",
            "mjpeg",
            "-vf",
            "scale=544:544:force_original_aspect_ratio=increase,crop=544:544",
            "-disposition:v:0",
            "attached_pic",
            "-metadata:s:v",
            "title=Album cover",
            "-metadata:s:v",
            "comment=Cover (front)",
        ]);
    } else {
        cmd.arg("-vn");
    }

    cmd.args([
        "-c:a",
        "libmp3lame",
        "-b:a",
        &format!("{bitrate}k"),
        "-write_xing",
        "1",
        "-id3v2_version",
        "3",
        "-metadata",
        &format!("title={title}"),
        "-metadata",
        &format!("artist={artist}"),
        "-metadata",
        &format!("album={album}"),
        "-metadata",
        "comment=Downloaded via MyMuse",
        "-f",
        "mp3",
    ])
    .arg(output_part_path);
    configure_background_command(&mut cmd);

    let output = timeout(Duration::from_secs(300), cmd.output())
        .await
        .map_err(|_| "FFmpeg conversion timed out".to_string())?
        .map_err(|e| format!("FFmpeg spawn failed: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(format!("FFmpeg failed ({}): {stderr}", output.status))
    }
}

pub fn normalize_bitrate(raw: Option<u16>) -> u16 {
    match raw {
        Some(128 | 192 | 256 | 320) => raw.unwrap(),
        _ => 320,
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&c| {
            !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && (c as u32) >= 0x20
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = collapsed.chars().take(140).collect();
    if trimmed.is_empty() {
        "MyMuse_Track".to_string()
    } else {
        trimmed
    }
}

fn ascii_fallback_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            'đ' => 'd',
            'Đ' => 'D',
            _ => c,
        })
        .filter(|c| c.is_ascii() && (*c as u32) >= 0x20 && (*c as u32) <= 0x7e)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "MyMuse_Track".to_string()
    } else {
        trimmed.to_string()
    }
}

fn build_mp3_filename(params: &Mp3RequestParams, resolved: &ResolvedAudio) -> String {
    let raw_title = params
        .title
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(if resolved.title.is_empty() {
            None
        } else {
            Some(resolved.title.as_str())
        })
        .unwrap_or(&params.video_id);
    let raw_artist = params
        .artist
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&resolved.artist);

    let title = sanitize_filename(raw_title);
    let artist = sanitize_filename(raw_artist);
    let base = if !raw_artist.is_empty()
        && !title.to_lowercase().contains(&artist.to_lowercase())
    {
        format!("{artist} - {title}")
    } else {
        title
    };
    format!("{}.mp3", sanitize_filename(&base))
}

fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("MyMuse_Track");
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("mp3");
    for i in 1..1000 {
        let next = dir.join(format!("{stem} ({i}).{ext}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_mp3_bitrates() {
        assert_eq!(normalize_bitrate(Some(320)), 320);
        assert_eq!(normalize_bitrate(Some(192)), 192);
        assert_eq!(normalize_bitrate(Some(999)), 320);
        assert_eq!(normalize_bitrate(None), 320);
    }

    #[test]
    fn sanitizes_filenames_safely() {
        assert_eq!(sanitize_filename("Song: <Test> / 1?"), "Song Test 1");
        assert_eq!(sanitize_filename(""), "MyMuse_Track");
    }
}
