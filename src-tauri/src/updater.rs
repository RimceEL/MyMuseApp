use crate::config::{
    configure_background_command, find_existing_binary, AppConfig, JsRuntime, JsRuntimeKind,
    RuntimeBinaries,
};
use flate2::read::GzDecoder;
use futures::StreamExt;
use reqwest::redirect::Policy;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;
use tokio::time::timeout;

const YTDLP_LATEST_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest";
const FFMPEG_STATIC_RELEASE: &str = "b6.1.1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedYtdlpMeta {
    len: u64,
    modified_ms: u64,
    version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupProgress {
    pub stage: String,
    pub status_key: String,
    pub message: String,
    pub online: bool,
    pub ytdlp_version: Option<String>,
    pub latest_version: Option<String>,
    pub ytdlp_updated: bool,
    pub ffmpeg_ready: bool,
    pub js_runtime: Option<String>,
    pub progress_percent: Option<u8>,
    pub error: Option<String>,
    pub base_url: Option<String>,
    pub token: Option<String>,
}

impl StartupProgress {
    pub fn initial() -> Self {
        Self {
            stage: "initializing".to_string(),
            status_key: "bootInitializing".to_string(),
            message: "Starting MyMuse...".to_string(),
            online: false,
            ytdlp_version: None,
            latest_version: None,
            ytdlp_updated: false,
            ffmpeg_ready: false,
            js_runtime: None,
            progress_percent: None,
            error: None,
            base_url: None,
            token: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub online: bool,
    pub updated: bool,
    pub previous_version: Option<String>,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub message: String,
}

#[derive(Clone)]
pub struct SidecarManager {
    pub cfg: Arc<AppConfig>,
    pub binaries: Arc<RwLock<RuntimeBinaries>>,
    pub exec_lock: Arc<RwLock<()>>,
    no_redirect_client: Client,
    download_client: Client,
}

impl SidecarManager {
    pub fn new(cfg: Arc<AppConfig>) -> Self {
        let initial_ytdlp = cfg.ytdlp_target_path();
        let no_redirect_client = Client::builder()
            .redirect(Policy::none())
            .tcp_nodelay(true)
            .timeout(Duration::from_secs(5))
            .user_agent("MyMuseDesktop/0.1")
            .build()
            .unwrap_or_else(|_| Client::new());

        let download_client = Client::builder()
            .tcp_nodelay(true)
            .timeout(Duration::from_secs(120))
            .user_agent("MyMuseDesktop/0.1")
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            cfg,
            binaries: Arc::new(RwLock::new(RuntimeBinaries::new_empty(initial_ytdlp))),
            exec_lock: Arc::new(RwLock::new(())),
            no_redirect_client,
            download_client,
        }
    }

    /// Discovers bundled/system sidecars and stages writable extractor into `app_local_data_dir/bin/`.
    pub async fn discover_and_stage(&self) {
        let _ = tokio::fs::create_dir_all(&self.cfg.bin_dir).await;

        let target_ytdlp = self.cfg.ytdlp_target_path();
        if !is_nonempty_file(&target_ytdlp) {
            for res_dir in &self.cfg.resource_bin_dirs {
                let bundled = res_dir.join(AppConfig::ytdlp_bin_name());
                if is_nonempty_file(&bundled) {
                    if let Ok(()) = copy_executable(&bundled, &target_ytdlp).await {
                        break;
                    }
                }
            }
        }

        // Fallback: look in common local locations for dev convenience
        if !is_nonempty_file(&target_ytdlp) {
            let mut candidates = Vec::new();
            if cfg!(target_os = "macos") {
                candidates.push(PathBuf::from("/opt/homebrew/bin/yt-dlp"));
                candidates.push(PathBuf::from("/usr/local/bin/yt-dlp"));
            }
            if let Some(found) = find_existing_binary(&candidates, &[AppConfig::ytdlp_bin_name()]) {
                if let Ok(meta) = std::fs::metadata(&found) {
                    if meta.len() > 512 * 1024 {
                        let _ = copy_executable(&found, &target_ytdlp).await;
                    }
                }
            }
        }

        let ffmpeg_path = self.discover_ffmpeg().await;
        let js_runtime = self.discover_js_runtime();
        let ytdlp_ready = is_nonempty_file(&target_ytdlp);
        let ytdlp_version = if ytdlp_ready {
            read_cached_or_live_ytdlp_version(&target_ytdlp).await
        } else {
            None
        };

        let mut guard = self.binaries.write().await;
        guard.ytdlp_path = target_ytdlp;
        guard.ytdlp_ready = ytdlp_ready;
        guard.ytdlp_version = ytdlp_version;
        guard.ffmpeg_path = ffmpeg_path;
        guard.js_runtime = js_runtime;
    }

    async fn discover_ffmpeg(&self) -> Option<PathBuf> {
        let mut candidates = vec![self.cfg.ffmpeg_target_path()];
        for res_dir in &self.cfg.resource_bin_dirs {
            candidates.push(res_dir.join(AppConfig::ffmpeg_bin_name()));
        }

        // Dev convenience: check sibling mymuse-backend/node_modules/ffmpeg-static
        if let Ok(cwd) = std::env::current_dir() {
            for root in [cwd.clone(), cwd.parent().map(Path::to_path_buf).unwrap_or_default()] {
                candidates.push(
                    root.join("mymuse-backend")
                        .join("node_modules")
                        .join("ffmpeg-static")
                        .join(AppConfig::ffmpeg_bin_name()),
                );
                candidates.push(
                    root.join("..")
                        .join("mymuse-backend")
                        .join("node_modules")
                        .join("ffmpeg-static")
                        .join(AppConfig::ffmpeg_bin_name()),
                );
            }
        }

        if cfg!(target_os = "macos") {
            candidates.push(PathBuf::from("/opt/homebrew/bin/ffmpeg"));
            candidates.push(PathBuf::from("/usr/local/bin/ffmpeg"));
        }

        let found = find_existing_binary(&candidates, &[AppConfig::ffmpeg_bin_name()]);
        if let Some(p) = &found {
            ensure_executable_permissions(p);
        }
        found
    }

    fn discover_js_runtime(&self) -> Option<JsRuntime> {
        // Check quickjs (tiny ~2MB), deno (recommended by yt-dlp), node, bun
        let mut qjs_candidates = vec![self.cfg.bin_dir.join(AppConfig::qjs_bin_name())];
        let mut deno_candidates = vec![self.cfg.bin_dir.join(AppConfig::deno_bin_name())];
        for res_dir in &self.cfg.resource_bin_dirs {
            qjs_candidates.push(res_dir.join(AppConfig::qjs_bin_name()));
            deno_candidates.push(res_dir.join(AppConfig::deno_bin_name()));
        }

        if cfg!(target_os = "macos") {
            deno_candidates.push(PathBuf::from("/opt/homebrew/bin/deno"));
            deno_candidates.push(PathBuf::from("/usr/local/bin/deno"));
            qjs_candidates.push(PathBuf::from("/opt/homebrew/bin/qjs"));
            qjs_candidates.push(PathBuf::from("/usr/local/bin/qjs"));
        }

        if let Some(p) = find_existing_binary(&deno_candidates, &[AppConfig::deno_bin_name()]) {
            ensure_executable_permissions(&p);
            return Some(JsRuntime {
                kind: JsRuntimeKind::Deno,
                path: p,
            });
        }

        if let Some(p) = find_existing_binary(&qjs_candidates, &[AppConfig::qjs_bin_name()]) {
            ensure_executable_permissions(&p);
            return Some(JsRuntime {
                kind: JsRuntimeKind::QuickJs,
                path: p,
            });
        }

        let mut node_candidates = Vec::new();
        if cfg!(target_os = "macos") {
            node_candidates.push(PathBuf::from("/opt/homebrew/bin/node"));
            node_candidates.push(PathBuf::from("/usr/local/bin/node"));
        }
        let node_name = if cfg!(windows) { "node.exe" } else { "node" };
        if let Some(p) = find_existing_binary(&node_candidates, &[node_name]) {
            return Some(JsRuntime {
                kind: JsRuntimeKind::Node,
                path: p,
            });
        }

        let bun_name = if cfg!(windows) { "bun.exe" } else { "bun" };
        if let Some(p) = find_existing_binary(&[], &[bun_name]) {
            return Some(JsRuntime {
                kind: JsRuntimeKind::Bun,
                path: p,
            });
        }

        None
    }

    /// Checks internet connectivity and auto-updates/installs `yt-dlp` (and static `ffmpeg` if missing)
    /// BEFORE opening the local host server.
    pub async fn run_prelaunch_check<F>(&self, mut on_progress: F) -> UpdateCheckResult
    where
        F: FnMut(StartupProgress),
    {
        self.discover_and_stage().await;
        let snapshot = self.binaries.read().await.clone();
        let previous_version = snapshot.ytdlp_version.clone();
        let mut ffmpeg_ready = snapshot.ffmpeg_path.is_some();
        let js_label = snapshot
            .js_runtime
            .as_ref()
            .map(|r| r.kind.cli_name().to_string());

        on_progress(StartupProgress {
            stage: "checking_network".to_string(),
            status_key: "bootCheckingNetwork".to_string(),
            message: "Checking for updates...".to_string(),
            online: false,
            ytdlp_version: previous_version.clone(),
            latest_version: None,
            ytdlp_updated: false,
            ffmpeg_ready,
            js_runtime: js_label.clone(),
            progress_percent: Some(15),
            error: None,
            base_url: None,
            token: None,
        });

        let latest_tag = self.fetch_latest_ytdlp_tag().await;
        let Some(latest_ver) = latest_tag else {
            let msg = if previous_version.is_some() {
                "Offline — using cached audio engine.".to_string()
            } else {
                "Offline — unable to prepare audio engine.".to_string()
            };
            on_progress(StartupProgress {
                stage: "checking_network".to_string(),
                status_key: if previous_version.is_some() {
                    "bootOfflineCached".to_string()
                } else {
                    "bootOfflineMissing".to_string()
                },
                message: msg.clone(),
                online: false,
                ytdlp_version: previous_version.clone(),
                latest_version: None,
                ytdlp_updated: false,
                ffmpeg_ready,
                js_runtime: js_label,
                progress_percent: Some(70),
                error: None,
                base_url: None,
                token: None,
            });
            return UpdateCheckResult {
                online: false,
                updated: false,
                previous_version: previous_version.clone(),
                current_version: previous_version,
                latest_version: None,
                message: msg,
            };
        };

        // Ensure audio processor exists if missing and we are online
        if !ffmpeg_ready {
            on_progress(StartupProgress {
                stage: "bootstrapping_ffmpeg".to_string(),
                status_key: "bootInstallingFfmpeg".to_string(),
                message: "Preparing audio processor...".to_string(),
                online: true,
                ytdlp_version: previous_version.clone(),
                latest_version: Some(latest_ver.clone()),
                ytdlp_updated: false,
                ffmpeg_ready: false,
                js_runtime: js_label.clone(),
                progress_percent: Some(30),
                error: None,
                base_url: None,
                token: None,
            });

            if let Ok(path) = self.download_static_ffmpeg().await {
                let mut guard = self.binaries.write().await;
                guard.ffmpeg_path = Some(path);
                ffmpeg_ready = true;
            }
        }

        if previous_version.as_deref() == Some(latest_ver.as_str()) {
            let msg = format!("Audio engine is up to date ({latest_ver}).");
            on_progress(StartupProgress {
                stage: "checking_network".to_string(),
                status_key: "bootUpToDate".to_string(),
                message: msg.clone(),
                online: true,
                ytdlp_version: previous_version.clone(),
                latest_version: Some(latest_ver.clone()),
                ytdlp_updated: false,
                ffmpeg_ready,
                js_runtime: js_label,
                progress_percent: Some(80),
                error: None,
                base_url: None,
                token: None,
            });
            return UpdateCheckResult {
                online: true,
                updated: false,
                previous_version: previous_version.clone(),
                current_version: previous_version,
                latest_version: Some(latest_ver),
                message: msg,
            };
        }

        // Update or install playback extractor
        let is_install = previous_version.is_none();
        on_progress(StartupProgress {
            stage: if is_install {
                "installing_ytdlp".to_string()
            } else {
                "updating_ytdlp".to_string()
            },
            status_key: if is_install {
                "bootInstallingYtdlp".to_string()
            } else {
                "bootUpdatingYtdlp".to_string()
            },
            message: if is_install {
                "Preparing audio engine...".to_string()
            } else {
                "Updating audio engine...".to_string()
            },
            online: true,
            ytdlp_version: previous_version.clone(),
            latest_version: Some(latest_ver.clone()),
            ytdlp_updated: false,
            ffmpeg_ready,
            js_runtime: js_label.clone(),
            progress_percent: Some(45),
            error: None,
            base_url: None,
            token: None,
        });

        let update_res = self.perform_ytdlp_update(&latest_ver).await;
        let current_version = {
            let guard = self.binaries.read().await;
            guard.ytdlp_version.clone()
        };

        match update_res {
            Ok(updated) => {
                let msg = if updated {
                    format!(
                        "Audio engine updated ({})",
                        current_version.as_deref().unwrap_or(&latest_ver)
                    )
                } else {
                    format!(
                        "Audio engine ready ({})",
                        current_version.as_deref().unwrap_or(&latest_ver)
                    )
                };
                on_progress(StartupProgress {
                    stage: "updating_ytdlp".to_string(),
                    status_key: "bootYtdlpUpdated".to_string(),
                    message: msg.clone(),
                    online: true,
                    ytdlp_version: current_version.clone(),
                    latest_version: Some(latest_ver.clone()),
                    ytdlp_updated: updated,
                    ffmpeg_ready,
                    js_runtime: js_label,
                    progress_percent: Some(85),
                    error: None,
                    base_url: None,
                    token: None,
                });
                UpdateCheckResult {
                    online: true,
                    updated,
                    previous_version,
                    current_version,
                    latest_version: Some(latest_ver),
                    message: msg,
                }
            }
            Err(err) => {
                let msg = "Update unavailable right now — using current audio engine.".to_string();
                on_progress(StartupProgress {
                    stage: "updating_ytdlp".to_string(),
                    status_key: "bootUpdateWarning".to_string(),
                    message: msg.clone(),
                    online: true,
                    ytdlp_version: current_version.clone(),
                    latest_version: Some(latest_ver.clone()),
                    ytdlp_updated: false,
                    ffmpeg_ready,
                    js_runtime: js_label,
                    progress_percent: Some(80),
                    error: Some(err),
                    base_url: None,
                    token: None,
                });
                UpdateCheckResult {
                    online: true,
                    updated: false,
                    previous_version,
                    current_version,
                    latest_version: Some(latest_ver),
                    message: msg,
                }
            }
        }
    }

    /// Manual or periodic update check while app is running.
    pub async fn check_and_update_now(&self) -> UpdateCheckResult {
        let result = self.run_prelaunch_check(|_| {}).await;
        if result.online {
            self.record_update_check_timestamp().await;
        }
        result
    }

    /// Background startup check: throttled to at most once every 6 hours so relaunching
    /// the app does not repeatedly spawn `yt-dlp -U` and spike CPU.
    pub async fn check_for_updates_if_stale(&self) {
        let marker = self.cfg.bin_dir.join("ytdlp-last-check.txt");
        if let Ok(raw) = tokio::fs::read_to_string(&marker).await {
            if let Ok(last_sec) = raw.trim().parse::<u64>() {
                let now_sec = std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if now_sec.saturating_sub(last_sec) < 6 * 60 * 60 {
                    return;
                }
            }
        }
        let _ = self.check_and_update_now().await;
    }

    async fn record_update_check_timestamp(&self) {
        let marker = self.cfg.bin_dir.join("ytdlp-last-check.txt");
        let now_sec = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = tokio::fs::write(marker, now_sec.to_string()).await;
    }

    pub fn spawn_periodic_updater(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 60 * 60));
            interval.tick().await; // skip immediate tick (startup task handles initial check)
            loop {
                interval.tick().await;
                let _ = self.check_and_update_now().await;
            }
        });
    }

    async fn fetch_latest_ytdlp_tag(&self) -> Option<String> {
        let res = self.no_redirect_client.head(YTDLP_LATEST_URL).send().await.ok()?;
        if let Some(loc) = res.headers().get(reqwest::header::LOCATION) {
            if let Ok(loc_str) = loc.to_str() {
                if let Some(tag) = loc_str.rsplit('/').next() {
                    let clean = tag.trim();
                    if !clean.is_empty() && clean != "latest" {
                        return Some(clean.to_string());
                    }
                }
            }
        }

        // Fallback via GitHub API if redirect header wasn't returned
        let api_res = self
            .no_redirect_client
            .get("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
            .send()
            .await
            .ok()?;
        if !api_res.status().is_success() {
            return None;
        }
        let json: serde_json::Value = api_res.json().await.ok()?;
        json.get("tag_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    async fn perform_ytdlp_update(&self, target_tag: &str) -> Result<bool, String> {
        // Hold exclusive lock so Windows never blocks replacing yt-dlp.exe during extraction
        let _write_guard = self.exec_lock.write().await;
        let target_path = self.cfg.ytdlp_target_path();

        // Tier 1: Try built-in `yt-dlp -U` when binary already exists
        if is_nonempty_file(&target_path) {
            let mut cmd = tokio::process::Command::new(&target_path);
            cmd.arg("-U");
            configure_background_command(&mut cmd);
            if let Ok(Ok(output)) = timeout(Duration::from_secs(60), cmd.output()).await {
                if output.status.success() {
                    ensure_executable_permissions(&target_path);
                    clear_macos_quarantine(&target_path);
                    if let Some(new_ver) = read_ytdlp_version(&target_path).await {
                        let mut guard = self.binaries.write().await;
                        guard.ytdlp_path = target_path.clone();
                        guard.ytdlp_ready = true;
                        guard.ytdlp_version = Some(new_ver.clone());
                        if new_ver == target_tag {
                            return Ok(true);
                        }
                    }
                }
            }
        }

        // Tier 2: Direct verified release binary download + atomic replacement
        self.download_verified_ytdlp(target_tag, &target_path).await?;
        let new_ver = read_ytdlp_version(&target_path)
            .await
            .ok_or_else(|| "Downloaded yt-dlp binary failed --version check".to_string())?;

        let mut guard = self.binaries.write().await;
        guard.ytdlp_path = target_path;
        guard.ytdlp_ready = true;
        guard.ytdlp_version = Some(new_ver);
        Ok(true)
    }

    async fn download_verified_ytdlp(&self, tag: &str, dest_path: &Path) -> Result<(), String> {
        let asset_name = ytdlp_asset_name();
        let asset_url =
            format!("https://github.com/yt-dlp/yt-dlp/releases/download/{tag}/{asset_name}");
        let sums_url =
            format!("https://github.com/yt-dlp/yt-dlp/releases/download/{tag}/SHA2-256SUMS");

        let expected_sha = self.fetch_expected_sha256(&sums_url, asset_name).await;

        let res = self
            .download_client
            .get(&asset_url)
            .send()
            .await
            .map_err(|e| format!("Download request failed: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("Download HTTP {}", res.status()));
        }

        let tmp_path = dest_path.with_extension("download.tmp");
        let _ = tokio::fs::remove_file(&tmp_path).await;

        let mut file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| format!("Failed creating temp file: {e}"))?;
        let mut hasher = Sha256::new();
        let mut stream = res.bytes_stream();
        let mut written: u64 = 0;

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| format!("Stream read failed: {e}"))?;
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("Disk write failed: {e}"))?;
            written += chunk.len() as u64;
        }
        file.flush()
            .await
            .map_err(|e| format!("Disk flush failed: {e}"))?;
        drop(file);

        if written < 1024 * 1024 {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err("Downloaded yt-dlp binary unexpectedly small".to_string());
        }

        if let Some(expected) = expected_sha {
            let actual = hex::encode(hasher.finalize());
            if !actual.eq_ignore_ascii_case(&expected) {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(format!(
                    "SHA-256 checksum mismatch (expected {expected}, got {actual})"
                ));
            }
        }

        ensure_executable_permissions(&tmp_path);
        clear_macos_quarantine(&tmp_path);
        atomic_replace_binary(&tmp_path, dest_path).await?;
        ensure_executable_permissions(dest_path);
        clear_macos_quarantine(dest_path);
        Ok(())
    }

    async fn fetch_expected_sha256(&self, sums_url: &str, asset_name: &str) -> Option<String> {
        let res = self.download_client.get(sums_url).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let text = res.text().await.ok()?;
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?;
            if name.trim_start_matches('*') == asset_name && hash.len() == 64 {
                return Some(hash.to_string());
            }
        }
        None
    }

    async fn download_static_ffmpeg(&self) -> Result<PathBuf, String> {
        let asset = ffmpeg_static_asset_name()
            .ok_or_else(|| "Unsupported OS/arch for ffmpeg-static".to_string())?;
        let url = format!(
            "https://github.com/eugeneware/ffmpeg-static/releases/download/{FFMPEG_STATIC_RELEASE}/{asset}"
        );
        let res = self
            .download_client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("ffmpeg download failed: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("ffmpeg HTTP {}", res.status()));
        }

        let gz_bytes = res
            .bytes()
            .await
            .map_err(|e| format!("ffmpeg read failed: {e}"))?;
        let dest = self.cfg.ffmpeg_target_path();
        let tmp = dest.with_extension("download.tmp");
        let tmp_clone = tmp.clone();

        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut decoder = GzDecoder::new(&gz_bytes[..]);
            let mut decoded = Vec::new();
            decoder
                .read_to_end(&mut decoded)
                .map_err(|e| format!("ffmpeg gunzip failed: {e}"))?;
            if decoded.len() < 1024 * 1024 {
                return Err("Decoded ffmpeg unexpectedly small".to_string());
            }
            std::fs::write(&tmp_clone, &decoded)
                .map_err(|e| format!("ffmpeg write failed: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("Join error: {e}"))??;

        ensure_executable_permissions(&tmp);
        clear_macos_quarantine(&tmp);
        atomic_replace_binary(&tmp, &dest).await?;
        ensure_executable_permissions(&dest);
        clear_macos_quarantine(&dest);
        Ok(dest)
    }
}

fn ytdlp_asset_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") {
            "yt-dlp_win_arm64.exe"
        } else {
            "yt-dlp.exe"
        }
    } else if cfg!(target_arch = "aarch64") {
        "yt-dlp_linux_aarch64"
    } else {
        "yt-dlp_linux"
    }
}

fn ffmpeg_static_asset_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            Some("ffmpeg-darwin-arm64.gz")
        } else {
            Some("ffmpeg-darwin-x64.gz")
        }
    } else if cfg!(target_os = "windows") {
        Some("ffmpeg-win32-x64.gz")
    } else if cfg!(target_os = "linux") {
        if cfg!(target_arch = "aarch64") {
            Some("ffmpeg-linux-arm64.gz")
        } else {
            Some("ffmpeg-linux-x64.gz")
        }
    } else {
        None
    }
}

fn ytdlp_meta_cache_path(ytdlp_path: &Path) -> PathBuf {
    ytdlp_path.with_extension("ver.json")
}

fn binary_fingerprint(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some((meta.len(), modified_ms))
}

async fn read_cached_or_live_ytdlp_version(ytdlp_path: &Path) -> Option<String> {
    if let Some((len, modified_ms)) = binary_fingerprint(ytdlp_path) {
        let meta_path = ytdlp_meta_cache_path(ytdlp_path);
        if let Ok(raw) = tokio::fs::read_to_string(&meta_path).await {
            if let Ok(cached) = serde_json::from_str::<CachedYtdlpMeta>(&raw) {
                if cached.len == len && cached.modified_ms == modified_ms && !cached.version.is_empty() {
                    return Some(cached.version);
                }
            }
        }
    }
    read_ytdlp_version(ytdlp_path).await
}

pub async fn read_ytdlp_version(ytdlp_path: &Path) -> Option<String> {
    if !is_nonempty_file(ytdlp_path) {
        return None;
    }
    let mut cmd = tokio::process::Command::new(ytdlp_path);
    cmd.arg("--version");
    configure_background_command(&mut cmd);
    let output = timeout(Duration::from_secs(6), cmd.output()).await.ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    let ver = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if ver.is_empty() {
        return None;
    }
    if let Some((len, modified_ms)) = binary_fingerprint(ytdlp_path) {
        let payload = CachedYtdlpMeta {
            len,
            modified_ms,
            version: ver.clone(),
        };
        if let Ok(json_bytes) = serde_json::to_vec(&payload) {
            let _ = tokio::fs::write(ytdlp_meta_cache_path(ytdlp_path), json_bytes).await;
        }
    }
    Some(ver)
}

fn is_nonempty_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

async fn copy_executable(src: &Path, dst: &Path) -> Result<(), String> {
    let tmp = dst.with_extension("copy.tmp");
    tokio::fs::copy(src, &tmp)
        .await
        .map_err(|e| format!("Copy failed: {e}"))?;
    ensure_executable_permissions(&tmp);
    clear_macos_quarantine(&tmp);
    atomic_replace_binary(&tmp, dst).await?;
    ensure_executable_permissions(dst);
    clear_macos_quarantine(dst);
    Ok(())
}

async fn atomic_replace_binary(tmp: &Path, dest: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let backup = dest.with_extension("old.exe");
        let _ = tokio::fs::remove_file(&backup).await;
        if dest.exists() {
            let _ = tokio::fs::rename(dest, &backup).await;
        }
        if let Err(err) = tokio::fs::rename(tmp, dest).await {
            if backup.exists() && !dest.exists() {
                let _ = tokio::fs::rename(&backup, dest).await;
            }
            return Err(format!("Failed replacing binary: {err}"));
        }
        let _ = tokio::fs::remove_file(&backup).await;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        tokio::fs::rename(tmp, dest)
            .await
            .map_err(|e| format!("Failed replacing binary: {e}"))
    }
}

fn ensure_executable_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn clear_macos_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(path)
            .output();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}
