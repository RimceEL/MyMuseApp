use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

pub const MAX_AUDIO_CACHE_BYTES: u64 = 350 * 1024 * 1024;
pub const MAX_MP3_CACHE_BYTES: u64 = 250 * 1024 * 1024;
pub const PROGRESSIVE_CACHE_THRESHOLD_BYTES: u64 = 30 * 1024 * 1024;
pub const MAX_M4A_REMUX_BYTES: u64 = 12 * 1024 * 1024;

pub const SEARCH_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
pub const SESSION_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
pub const SUGGESTIONS_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
pub const UPNEXT_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const LYRICS_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
pub const EXPLORE_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const HOME_FEED_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
pub const CHARTS_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const TOPIC_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const ARTIST_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
pub const ARTWORK_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
pub const DEFAULT_STREAM_TTL: Duration = Duration::from_secs(4 * 60 * 60);
pub const PREFETCH_CONCURRENCY: usize = 1;

pub const ALLOWED_ARTWORK_HOSTS: &[&str] = &[
    "i.ytimg.com",
    "i9.ytimg.com",
    "s.ytimg.com",
    "ytimg.com",
    "img.youtube.com",
    "lh3.googleusercontent.com",
    "yt3.googleusercontent.com",
    "yt3.ggpht.com",
];

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bin_dir: PathBuf,
    pub audio_cache_dir: PathBuf,
    pub mp3_cache_dir: PathBuf,
    pub ytdlp_cache_dir: PathBuf,
    pub resource_bin_dirs: Vec<PathBuf>,
    pub downloads_dir: Option<PathBuf>,
}

impl AppConfig {
    pub fn ytdlp_bin_name() -> &'static str {
        if cfg!(windows) {
            "yt-dlp.exe"
        } else {
            "yt-dlp"
        }
    }

    pub fn ffmpeg_bin_name() -> &'static str {
        if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        }
    }

    pub fn deno_bin_name() -> &'static str {
        if cfg!(windows) {
            "deno.exe"
        } else {
            "deno"
        }
    }

    pub fn qjs_bin_name() -> &'static str {
        if cfg!(windows) {
            "qjs.exe"
        } else {
            "qjs"
        }
    }

    pub fn ytdlp_target_path(&self) -> PathBuf {
        self.bin_dir.join(Self::ytdlp_bin_name())
    }

    pub fn ffmpeg_target_path(&self) -> PathBuf {
        self.bin_dir.join(Self::ffmpeg_bin_name())
    }

    pub fn local_data_dir(&self) -> PathBuf {
        self.bin_dir
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.bin_dir.clone())
    }

    pub fn youtube_session_path(&self) -> PathBuf {
        self.local_data_dir().join("youtube_session.json")
    }

    pub fn youtube_webview_dir(&self) -> PathBuf {
        self.local_data_dir().join("yt-auth-webview")
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum JsRuntimeKind {
    Deno,
    QuickJs,
    Node,
    Bun,
}

impl JsRuntimeKind {
    pub fn cli_name(self) -> &'static str {
        match self {
            JsRuntimeKind::Deno => "deno",
            JsRuntimeKind::QuickJs => "quickjs",
            JsRuntimeKind::Node => "node",
            JsRuntimeKind::Bun => "bun",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JsRuntime {
    pub kind: JsRuntimeKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBinaries {
    pub ytdlp_path: PathBuf,
    pub ytdlp_ready: bool,
    pub ytdlp_version: Option<String>,
    pub ffmpeg_path: Option<PathBuf>,
    pub js_runtime: Option<JsRuntime>,
}

impl RuntimeBinaries {
    pub fn new_empty(ytdlp_path: PathBuf) -> Self {
        Self {
            ytdlp_path,
            ytdlp_ready: false,
            ytdlp_version: None,
            ffmpeg_path: None,
            js_runtime: None,
        }
    }
}

/// Validates artwork URLs against an HTTPS-only YouTube/Google image host allowlist to prevent SSRF.
pub fn is_allowed_artwork_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    ALLOWED_ARTWORK_HOSTS
        .iter()
        .any(|allowed| lower == *allowed || lower.ends_with(&format!(".{allowed}")))
}

/// Prevents Windows GUI builds from flashing console windows when spawning sidecar CLI binaries.
pub fn configure_background_command(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Resolves an executable in explicit candidate paths first, then falls back to `PATH`.
pub fn find_existing_binary(candidates: &[PathBuf], path_names: &[&str]) -> Option<PathBuf> {
    for candidate in candidates {
        if is_executable_file(candidate) {
            return Some(candidate.clone());
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in path_names {
                let p = dir.join(name);
                if is_executable_file(&p) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.len() > 0
}
