use crate::config::configure_background_command;
use crate::updater::SidecarManager;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{broadcast, Semaphore};
use tokio::time::timeout;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormatInfo {
    pub format_id: String,
    pub ext: String,
    pub acodec: String,
    pub abr: f64,
    pub asr: u32,
    pub filesize: u64,
    pub filesize_approx: u64,
    pub protocol: String,
    pub url: String,
    pub available_at: u64,
    pub http_headers: HashMap<String, String>,
    #[serde(default)]
    pub is_drc: bool,
    #[serde(default)]
    pub hls_segments: Vec<String>,
    #[serde(default)]
    pub hls_seg_durations: Vec<f64>,
    #[serde(default)]
    pub hls_init_url: Option<String>,
    #[serde(default)]
    pub hls_is_fmp4: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedMedia {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: u64,
    pub thumbnail: String,
    pub audio_formats: Vec<AudioFormatInfo>,
    #[serde(default)]
    pub client_used: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractErrorKind {
    LoginRequired,
    Unavailable,
    Other,
}

#[derive(Debug, Clone)]
pub struct ExtractError {
    pub kind: ExtractErrorKind,
    pub message: String,
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// Runs standalone extractor sidecar asynchronously with semaphore throttling,
/// per-videoId in-flight deduplication, persistent JS cache, and RwLock coordination with self-updater.
pub struct YtdlpRunner {
    sidecars: Arc<SidecarManager>,
    cache_dir: PathBuf,
    semaphore: Arc<Semaphore>,
    inflight: StdMutex<HashMap<String, broadcast::Sender<Result<ExtractedMedia, ExtractError>>>>,
}

struct InflightExtractGuard<'a> {
    map: &'a StdMutex<HashMap<String, broadcast::Sender<Result<ExtractedMedia, ExtractError>>>>,
    key: String,
    done: bool,
}

impl<'a> InflightExtractGuard<'a> {
    fn complete(mut self, res: &Result<ExtractedMedia, ExtractError>) {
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

impl Drop for InflightExtractGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
        }
    }
}

impl YtdlpRunner {
    pub fn new(sidecars: Arc<SidecarManager>, cache_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            sidecars,
            cache_dir,
            semaphore: Arc::new(Semaphore::new(4)),
            inflight: StdMutex::new(HashMap::new()),
        }
    }

    pub async fn is_ready(&self) -> bool {
        self.sidecars.binaries.read().await.ytdlp_ready
    }

    pub async fn extract(&self, video_id: &str) -> Result<ExtractedMedia, ExtractError> {
        for _ in 0..2 {
            let mut rx_opt = None;
            {
                let mut guard = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tx) = guard.get(video_id) {
                    rx_opt = Some(tx.subscribe());
                } else {
                    let (tx, _) = broadcast::channel(1);
                    guard.insert(video_id.to_string(), tx);
                }
            }

            if let Some(mut rx) = rx_opt {
                match rx.recv().await {
                    Ok(res) => return res,
                    // If the original caller dropped/cancelled mid-extraction, take over cleanly
                    Err(_) => continue,
                }
            }

            let guard = InflightExtractGuard {
                map: &self.inflight,
                key: video_id.to_string(),
                done: false,
            };
            let res = self.run_extract_inner(video_id).await;
            guard.complete(&res);
            return res;
        }

        Err(ExtractError {
            kind: ExtractErrorKind::Other,
            message: "Extraction waiter dropped".to_string(),
        })
    }

    async fn run_extract_inner(&self, video_id: &str) -> Result<ExtractedMedia, ExtractError> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| ExtractError {
                kind: ExtractErrorKind::Other,
                message: "yt-dlp runner closed".to_string(),
            })?;

        // Shared read lock prevents Windows file-in-use conflicts during yt-dlp self-update
        let _exec_guard = self.sidecars.exec_lock.read().await;
        let bins = self.sidecars.binaries.read().await.clone();

        if !bins.ytdlp_ready && !bins.ytdlp_path.exists() {
            return Err(ExtractError {
                kind: ExtractErrorKind::Other,
                message: "yt-dlp binary is not available yet".to_string(),
            });
        }

        let mut cmd = tokio::process::Command::new(&bins.ytdlp_path);
        cmd.kill_on_drop(true);
        cmd.args([
            "-J",
            "--no-playlist",
            "--skip-download",
            "--no-warnings",
            "--quiet",
            "--ignore-config",
            "--no-check-formats",
            "--no-write-subs",
            "--no-write-auto-subs",
            "--extractor-args",
            "youtube:skip=translated_subs",
            "--socket-timeout",
            "10",
            "--extractor-retries",
            "1",
        ]);
        cmd.arg("--cache-dir").arg(&self.cache_dir);

        if let Some(js) = &bins.js_runtime {
            cmd.args([
                "--js-runtimes",
                &format!("{}:{}", js.kind.cli_name(), js.path.display()),
            ]);
        }

        cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));
        configure_background_command(&mut cmd);

        let output = timeout(Duration::from_secs(40), cmd.output())
            .await
            .map_err(|_| ExtractError {
                kind: ExtractErrorKind::Other,
                message: format!("Extraction timeout for {video_id}"),
            })?
            .map_err(|e| ExtractError {
                kind: ExtractErrorKind::Other,
                message: format!("Failed spawning yt-dlp: {e}"),
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let msg = if stderr.is_empty() {
                format!("yt-dlp exited with status {}", output.status)
            } else {
                stderr
            };
            let lower = msg.to_ascii_lowercase();
            let kind = if lower.contains("sign in")
                || lower.contains("cookies")
                || lower.contains("login")
            {
                ExtractErrorKind::LoginRequired
            } else if lower.contains("unavailable")
                || lower.contains("private")
                || lower.contains("removed")
            {
                ExtractErrorKind::Unavailable
            } else {
                ExtractErrorKind::Other
            };
            return Err(ExtractError { kind, message: msg });
        }

        let info: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| {
            ExtractError {
                kind: ExtractErrorKind::Other,
                message: format!("Invalid yt-dlp JSON output: {e}"),
            }
        })?;

        parse_ytdlp_info(video_id, &info).ok_or_else(|| ExtractError {
            kind: ExtractErrorKind::Other,
            message: "No media info returned by yt-dlp".to_string(),
        })
    }
}

fn parse_ytdlp_info(video_id: &str, info: &serde_json::Value) -> Option<ExtractedMedia> {
    if !info.is_object() {
        return None;
    }

    let base_headers = extract_headers(info.get("http_headers"));
    let mut audio_formats = Vec::new();

    if let Some(formats) = info.get("formats").and_then(|v| v.as_array()) {
        for fmt in formats {
            let Some(url) = fmt.get("url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
                continue;
            };
            let vcodec = fmt.get("vcodec").and_then(|v| v.as_str()).unwrap_or("");
            if !vcodec.is_empty() && vcodec != "none" {
                continue;
            }

            let fmt_id = fmt
                .get("format_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let protocol = fmt
                .get("protocol")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let acodec_raw = fmt.get("acodec").and_then(|v| v.as_str()).unwrap_or("");
            let format_note = fmt
                .get("format_note")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            let is_hls_audio = protocol == "m3u8_native"
                && (fmt_id == "234"
                    || fmt_id == "233"
                    || fmt_id == "235"
                    || (!acodec_raw.is_empty() && acodec_raw != "none"));
            if !is_hls_audio && (acodec_raw.is_empty() || acodec_raw == "none") {
                continue;
            }

            let ext = if is_hls_audio {
                let raw_ext = fmt.get("ext").and_then(|v| v.as_str()).unwrap_or("");
                if raw_ext.is_empty() || raw_ext == "mp4" {
                    "m4a".to_string()
                } else {
                    raw_ext.to_string()
                }
            } else {
                fmt.get("ext")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };

            let acodec = if is_hls_audio && (acodec_raw.is_empty() || acodec_raw == "none") {
                "aac".to_string()
            } else {
                acodec_raw.to_string()
            };

            let raw_abr = fmt
                .get("abr")
                .and_then(|v| v.as_f64())
                .or_else(|| fmt.get("tbr").and_then(|v| v.as_f64()))
                .unwrap_or(0.0);
            let abr = if is_hls_audio && raw_abr <= 0.0 {
                match fmt_id.as_str() {
                    "235" => 256.0,
                    "234" => 132.0,
                    _ => 48.0,
                }
            } else {
                raw_abr
            };

            let asr = fmt
                .get("asr")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32)
                .unwrap_or(if is_hls_audio { 44100 } else { 0 });

            let filesize = fmt.get("filesize").and_then(|v| v.as_u64()).unwrap_or(0);
            let filesize_approx = fmt
                .get("filesize_approx")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let available_at = fmt
                .get("available_at")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let is_drc = fmt_id.ends_with("-drc")
                || format_note.to_ascii_lowercase().contains("drc");

            let fmt_headers = extract_headers(fmt.get("http_headers"));
            let http_headers = if fmt_headers.is_empty() {
                base_headers.clone()
            } else {
                fmt_headers
            };

            audio_formats.push(AudioFormatInfo {
                format_id: fmt_id,
                ext,
                acodec,
                abr,
                asr,
                filesize,
                filesize_approx,
                protocol,
                url: url.to_string(),
                available_at,
                http_headers,
                is_drc,
                hls_segments: Vec::new(),
                hls_seg_durations: Vec::new(),
                hls_init_url: None,
                hls_is_fmp4: false,
            });
        }
    }

    let id = info
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(video_id)
        .to_string();
    let title = info
        .get("track")
        .and_then(|v| v.as_str())
        .or_else(|| info.get("title").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let artist = info
        .get("artist")
        .and_then(|v| v.as_str())
        .or_else(|| info.get("creator").and_then(|v| v.as_str()))
        .or_else(|| info.get("uploader").and_then(|v| v.as_str()))
        .or_else(|| info.get("channel").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let album = info
        .get("album")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let duration = info
        .get("duration")
        .and_then(|v| v.as_f64())
        .map(|d| d.max(0.0).round() as u64)
        .unwrap_or(0);
    let thumbnail = info
        .get("thumbnail")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    Some(ExtractedMedia {
        id,
        title,
        artist,
        album,
        duration,
        thumbnail,
        audio_formats,
        client_used: "ytdlp".to_string(),
    })
}

fn extract_headers(val: Option<&serde_json::Value>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(obj) = val.and_then(|v| v.as_object()) else {
        return map;
    };
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            map.insert(k.clone(), s.to_string());
        }
    }
    map
}
