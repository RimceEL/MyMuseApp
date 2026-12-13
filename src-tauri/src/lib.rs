pub mod cache;
pub mod config;
pub mod innertube;
pub mod mp3;
pub mod server;
pub mod sources;
pub mod stream;
pub mod updater;
pub mod youtube_auth;
pub mod ytdlp;

use crate::config::{AppConfig, RuntimeBinaries};
use crate::innertube::InnertubeClient;
use crate::mp3::{normalize_bitrate, Mp3Pipeline, Mp3RequestParams};
use crate::server::start_local_server;
use crate::stream::StreamPipeline;
use crate::updater::{SidecarManager, StartupProgress, UpdateCheckResult};
use crate::youtube_auth::{
    build_session_from_cookies, delete_session_from_disk,
    load_session_from_disk, parse_cookie_input, save_session_to_disk, YouTubeAuthStatusDto,
};
use crate::ytdlp::YtdlpRunner;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfigDto {
    pub port: u16,
    pub base_url: String,
    pub token: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeDiagnostics {
    pub ytdlp_ready: bool,
    pub ytdlp_version: Option<String>,
    pub ytdlp_path: String,
    pub ffmpeg_ready: bool,
    pub ffmpeg_path: Option<String>,
    pub js_runtime: Option<String>,
    pub bin_dir: String,
    pub audio_cache_dir: String,
    pub mp3_cache_dir: String,
    pub port: Option<u16>,
}

pub struct DesktopState {
    pub cfg: Arc<AppConfig>,
    pub sidecars: Arc<SidecarManager>,
    pub innertube: Arc<InnertubeClient>,
    pub stream: Arc<StreamPipeline>,
    pub mp3: Arc<Mp3Pipeline>,
    pub startup_status: Arc<StdRwLock<StartupProgress>>,
    pub server_config: Arc<RwLock<Option<ServerConfigDto>>>,
}

#[tauri::command]
fn get_startup_status(state: tauri::State<'_, DesktopState>) -> Result<StartupProgress, String> {
    let guard = state
        .startup_status
        .read()
        .map_err(|_| "Failed reading startup status".to_string())?;
    Ok(guard.clone())
}

#[tauri::command]
async fn get_server_config(
    state: tauri::State<'_, DesktopState>,
) -> Result<Option<ServerConfigDto>, String> {
    Ok(state.server_config.read().await.clone())
}

#[tauri::command]
async fn check_ytdlp_update_now(
    state: tauri::State<'_, DesktopState>,
) -> Result<UpdateCheckResult, String> {
    Ok(state.sidecars.check_and_update_now().await)
}

#[tauri::command]
async fn get_runtime_diagnostics(
    state: tauri::State<'_, DesktopState>,
) -> Result<RuntimeDiagnostics, String> {
    let bins: RuntimeBinaries = state.sidecars.binaries.read().await.clone();
    let srv = state.server_config.read().await.clone();
    Ok(RuntimeDiagnostics {
        ytdlp_ready: bins.ytdlp_ready,
        ytdlp_version: bins.ytdlp_version,
        ytdlp_path: bins.ytdlp_path.to_string_lossy().to_string(),
        ffmpeg_ready: bins.ffmpeg_path.is_some(),
        ffmpeg_path: bins
            .ffmpeg_path
            .map(|p| p.to_string_lossy().to_string()),
        js_runtime: bins
            .js_runtime
            .map(|j| format!("{} ({})", j.kind.cli_name(), j.path.display())),
        bin_dir: state.cfg.bin_dir.to_string_lossy().to_string(),
        audio_cache_dir: state.cfg.audio_cache_dir.to_string_lossy().to_string(),
        mp3_cache_dir: state.cfg.mp3_cache_dir.to_string_lossy().to_string(),
        port: srv.map(|s| s.port),
    })
}

#[tauri::command]
async fn save_mp3_to_downloads(
    state: tauri::State<'_, DesktopState>,
    video_id: String,
    bitrate: Option<u16>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    thumbnail: Option<String>,
) -> Result<String, String> {
    if !crate::stream::is_valid_video_id(&video_id) {
        return Err("Invalid track ID".to_string());
    }
    let safe_thumb = thumbnail.filter(|u| crate::config::is_allowed_artwork_url(u));
    let params = Mp3RequestParams {
        video_id,
        bitrate: normalize_bitrate(bitrate),
        title,
        artist,
        album,
        thumbnail: safe_thumb,
    };
    let saved_path = state.mp3.save_mp3_to_downloads(&params).await?;
    Ok(saved_path.to_string_lossy().to_string())
}

#[tauri::command]
async fn save_text_file(path: String, content: String) -> Result<(), String> {
    tokio::fs::write(&path, content.as_bytes())
        .await
        .map_err(|e| format!("Failed saving file: {e}"))
}

#[tauri::command]
async fn open_downloads_folder(state: tauri::State<'_, DesktopState>) -> Result<(), String> {
    let base_dir = state
        .cfg
        .downloads_dir
        .clone()
        .or_else(dirs::download_dir)
        .ok_or_else(|| "Downloads folder not found".to_string())?;
    let target = base_dir.join("MyMuse");
    let _ = tokio::fs::create_dir_all(&target).await;

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("Failed opening Finder: {e}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("Failed opening Explorer: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("Failed opening folder: {e}"))?;
    }
    Ok(())
}

fn cookie_domain_priority(domain: &str) -> u8 {
    let lower = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    if lower == "music.youtube.com" {
        3
    } else if lower == "youtube.com" || lower.ends_with(".youtube.com") {
        2
    } else if lower == "google.com" || lower.ends_with(".google.com") {
        1
    } else {
        0
    }
}

fn extract_prioritized_youtube_cookies<I>(items: I) -> HashMap<String, String>
where
    I: IntoIterator<Item = (String, String, String)>,
{
    let mut best: HashMap<String, (u8, String)> = HashMap::new();
    for (domain, name, val) in items {
        let prio = cookie_domain_priority(&domain);
        if prio == 0 || name.is_empty() || val.is_empty() {
            continue;
        }
        match best.get(&name) {
            Some((existing_prio, _)) if *existing_prio > prio => {}
            _ => {
                best.insert(name, (prio, val));
            }
        }
    }
    best.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

async fn collect_webview_youtube_cookies_async(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
) -> HashMap<String, String> {
    #[cfg(target_os = "macos")]
    {
        let win_clone = win.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        if app
            .run_on_main_thread(move || {
                let cookies = win_clone.cookies().unwrap_or_default();
                let tuples: Vec<(String, String, String)> = cookies
                    .into_iter()
                    .map(|c| {
                        (
                            c.domain().unwrap_or("").to_string(),
                            c.name().to_string(),
                            c.value().to_string(),
                        )
                    })
                    .collect();
                let _ = tx.send(tuples);
            })
            .is_ok()
        {
            if let Ok(tuples) = rx.await {
                return extract_prioritized_youtube_cookies(tuples);
            }
        }
        return HashMap::new();
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        let mut tuples: Vec<(String, String, String)> = Vec::new();
        if let Ok(all) = win.cookies() {
            for c in all {
                tuples.push((
                    c.domain().unwrap_or("").to_string(),
                    c.name().to_string(),
                    c.value().to_string(),
                ));
            }
        }
        if tuples.is_empty() {
            for (raw_url, fallback_domain) in [
                ("https://accounts.google.com/", ".google.com"),
                ("https://www.youtube.com/", ".youtube.com"),
                ("https://music.youtube.com/", "music.youtube.com"),
            ] {
                if let Ok(parsed) = url::Url::parse(raw_url) {
                    if let Ok(cookies) = win.cookies_for_url(parsed) {
                        for c in cookies {
                            tuples.push((
                                c.domain().unwrap_or(fallback_domain).to_string(),
                                c.name().to_string(),
                                c.value().to_string(),
                            ));
                        }
                    }
                }
            }
        }
        extract_prioritized_youtube_cookies(tuples)
    }
}

async fn activate_youtube_session_from_map(
    app: &AppHandle,
    state: &DesktopState,
    cookie_map: HashMap<String, String>,
) -> Result<YouTubeAuthStatusDto, String> {
    let mut session = build_session_from_cookies(cookie_map)?;
    state.innertube.verify_and_fetch_account(&mut session).await?;
    save_session_to_disk(&state.cfg.youtube_session_path(), &session)?;
    let dto = session.to_status_dto();
    state.innertube.set_youtube_auth(Some(session)).await;
    let _ = app.emit("youtube-auth-changed", &dto);
    Ok(dto)
}

#[tauri::command]
async fn get_youtube_auth_status(
    state: tauri::State<'_, DesktopState>,
) -> Result<YouTubeAuthStatusDto, String> {
    Ok(state.innertube.get_youtube_auth_status().await)
}

#[cfg(target_os = "macos")]
const YT_LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15";
#[cfg(target_os = "windows")]
const YT_LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
#[cfg(all(unix, not(target_os = "macos")))]
const YT_LOGIN_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn is_allowed_login_url(url: &url::Url) -> bool {
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return false;
    }
    if url.host_str() == Some("www.google.com") && url.path().starts_with("/chrome") {
        return false;
    }
    true
}

#[tauri::command]
async fn open_youtube_login(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<YouTubeAuthStatusDto, String> {
    if let Some(existing) = app.get_webview_window("yt-login") {
        let map = collect_webview_youtube_cookies_async(&app, &existing).await;
        if let Ok(dto) = activate_youtube_session_from_map(&app, state.inner(), map).await {
            let _ = existing.close();
            return Ok(dto);
        }
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(state.innertube.get_youtube_auth_status().await);
    }

    let login_url = url::Url::parse(
        "https://accounts.google.com/ServiceLogin?service=youtube&hl=en&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F",
    )
    .map_err(|e| format!("Invalid login URL: {e}"))?;

    let app_handle = app.clone();
    let app_for_popup = app.clone();
    let finishing = Arc::new(AtomicBool::new(false));
    let data_dir = state.cfg.youtube_webview_dir();

    let win = tauri::WebviewWindowBuilder::new(
        &app,
        "yt-login",
        tauri::WebviewUrl::External(login_url),
    )
    .title("Sign in to YouTube Music — MyMuse")
    .inner_size(500.0, 720.0)
    .center()
    .user_agent(YT_LOGIN_USER_AGENT)
    .data_directory(data_dir)
    .on_navigation(|url| is_allowed_login_url(url))
    .on_new_window(move |url, _features| {
        if is_allowed_login_url(&url) {
            if let Some(w) = app_for_popup.get_webview_window("yt-login") {
                let _ = w.navigate(url);
            }
        }
        tauri::webview::NewWindowResponse::Deny
    })
    .on_page_load(move |webview_win, payload| {
        if payload.event() != tauri::webview::PageLoadEvent::Finished {
            return;
        }
        let host = payload.url().host_str().unwrap_or("").to_ascii_lowercase();
        let path = payload.url().path();
        let on_youtube_music = host == "music.youtube.com"
            || (host == "www.youtube.com" && !path.starts_with("/signin"));
        if !on_youtube_music {
            return;
        }
        if finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        let app_clone = app_handle.clone();
        let win_clone = webview_win.clone();
        let finishing_clone = finishing.clone();
        tauri::async_runtime::spawn(async move {
            let mut last_verify_err: Option<String> = None;
            for delay_ms in [200u64, 450u64, 900u64, 1500u64] {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                let map = collect_webview_youtube_cookies_async(&app_clone, &win_clone).await;
                let has_raw_cookies = build_session_from_cookies(map.clone()).is_ok();
                let desktop = app_clone.state::<DesktopState>();
                match activate_youtube_session_from_map(&app_clone, desktop.inner(), map).await {
                    Ok(_) => {
                        let _ = win_clone.close();
                        return;
                    }
                    Err(err) => {
                        if has_raw_cookies {
                            last_verify_err = Some(err);
                        }
                    }
                }
            }
            if let Some(err) = last_verify_err {
                eprintln!("[youtube_auth] webview verification error: {err}");
                let _ = app_clone.emit("youtube-auth-error", &err);
            }
            finishing_clone.store(false, Ordering::SeqCst);
        });
    })
    .build()
    .map_err(|e| format!("Could not open YouTube sign-in window: {e}"))?;

    let _ = win.set_focus();
    Ok(state.innertube.get_youtube_auth_status().await)
}

#[tauri::command]
async fn complete_youtube_login(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<YouTubeAuthStatusDto, String> {
    let win = app
        .get_webview_window("yt-login")
        .ok_or_else(|| "Sign-in window is not open. Please click Sign in first.".to_string())?;
    let map = collect_webview_youtube_cookies_async(&app, &win).await;
    let dto = activate_youtube_session_from_map(&app, state.inner(), map).await?;
    let _ = win.close();
    Ok(dto)
}

#[tauri::command]
async fn import_youtube_cookies(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
    raw_cookies: String,
) -> Result<YouTubeAuthStatusDto, String> {
    let map = parse_cookie_input(&raw_cookies);
    if map.is_empty() {
        return Err("No valid YouTube cookies found in pasted text.".to_string());
    }
    activate_youtube_session_from_map(&app, state.inner(), map).await
}

#[tauri::command]
async fn logout_youtube(
    app: AppHandle,
    state: tauri::State<'_, DesktopState>,
) -> Result<YouTubeAuthStatusDto, String> {
    state.innertube.set_youtube_auth(None).await;
    delete_session_from_disk(&state.cfg.youtube_session_path());
    if let Some(win) = app.get_webview_window("yt-login") {
        let _ = win.clear_all_browsing_data();
        let _ = win.close();
    }
    let _ = std::fs::remove_dir_all(state.cfg.youtube_webview_dir());
    let dto = YouTubeAuthStatusDto::default();
    let _ = app.emit("youtube-auth-changed", &dto);
    Ok(dto)
}

fn emit_progress(
    app: &AppHandle,
    status_lock: &StdRwLock<StartupProgress>,
    progress: StartupProgress,
) {
    if let Ok(mut guard) = status_lock.write() {
        *guard = progress.clone();
    }
    let _ = app.emit("startup-progress", &progress);
}

fn resolve_app_config(app: &AppHandle) -> AppConfig {
    let local_data_dir = app
        .path()
        .app_local_data_dir()
        .ok()
        .or_else(|| dirs::data_local_dir().map(|p| p.join("MyMuse")))
        .unwrap_or_else(|| PathBuf::from(".mymuse-data"));

    let cache_dir = app
        .path()
        .app_cache_dir()
        .ok()
        .or_else(|| dirs::cache_dir().map(|p| p.join("MyMuse")))
        .unwrap_or_else(|| local_data_dir.join("cache"));

    let mut resource_bin_dirs = Vec::new();
    if let Ok(res_dir) = app.path().resource_dir() {
        resource_bin_dirs.push(res_dir.join("resources").join("bin"));
        resource_bin_dirs.push(res_dir.join("bin"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        resource_bin_dirs.push(cwd.join("resources").join("bin"));
        resource_bin_dirs.push(cwd.join("src-tauri").join("resources").join("bin"));
    }

    AppConfig {
        bin_dir: local_data_dir.join("bin"),
        audio_cache_dir: cache_dir.join("audio"),
        mp3_cache_dir: cache_dir.join("mp3"),
        ytdlp_cache_dir: cache_dir.join("ytdlp"),
        resource_bin_dirs,
        downloads_dir: app.path().download_dir().ok().or_else(dirs::download_dir),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let cfg = Arc::new(resolve_app_config(&handle));
            let sidecars = Arc::new(SidecarManager::new(cfg.clone()));
            let innertube = Arc::new(InnertubeClient::new());
            if let Some(saved_yt) = load_session_from_disk(&cfg.youtube_session_path()) {
                tauri::async_runtime::block_on(innertube.set_youtube_auth(Some(saved_yt)));
            }
            let ytdlp = Arc::new(YtdlpRunner::new(
                sidecars.clone(),
                cfg.ytdlp_cache_dir.clone(),
            ));
            let stream = StreamPipeline::new(
                cfg.clone(),
                sidecars.clone(),
                ytdlp,
                innertube.clone(),
            );
            let mp3 = Mp3Pipeline::new(cfg.clone(), sidecars.clone(), stream.clone());
            let startup_status = Arc::new(StdRwLock::new(StartupProgress::initial()));
            let server_config = Arc::new(RwLock::new(None));

            let state_cfg_for_server = cfg.clone();
            let state = DesktopState {
                cfg,
                sidecars: sidecars.clone(),
                innertube: innertube.clone(),
                stream: stream.clone(),
                mp3: mp3.clone(),
                startup_status: startup_status.clone(),
                server_config: server_config.clone(),
            };
            app.manage(state);

            tauri::async_runtime::spawn(async move {
                // Start warming metadata connection pool immediately in parallel
                let it_warm = innertube.clone();
                let st_warm = stream.clone();
                tokio::spawn(async move {
                    tokio::join!(it_warm.warm_up(), st_warm.warm_up_sources());
                });

                // 1. Discover staged sidecars on disk (<5ms when bundled)
                sidecars.discover_and_stage().await;
                let bins_snapshot = sidecars.binaries.read().await.clone();

                // Fast-path launch: if core extractor binary exists on disk, open UI immediately
                // and run network update checks asynchronously in the background.
                let (update_online, latest_ver, ytdlp_updated) = if bins_snapshot.ytdlp_ready {
                    (true, bins_snapshot.ytdlp_version.clone(), false)
                } else {
                    let res = sidecars
                        .run_prelaunch_check(|prog| {
                            emit_progress(&handle, &startup_status, prog);
                        })
                        .await;
                    (res.online, res.latest_version, res.updated)
                };

                let bins = sidecars.binaries.read().await.clone();
                let js_label = bins
                    .js_runtime
                    .as_ref()
                    .map(|j| j.kind.cli_name().to_string());

                emit_progress(
                    &handle,
                    &startup_status,
                    StartupProgress {
                        stage: "starting_server".to_string(),
                        status_key: "bootStartingServer".to_string(),
                        message: "Starting local audio service...".to_string(),
                        online: update_online,
                        ytdlp_version: bins.ytdlp_version.clone(),
                        latest_version: latest_ver.clone(),
                        ytdlp_updated,
                        ffmpeg_ready: bins.ffmpeg_path.is_some(),
                        js_runtime: js_label.clone(),
                        progress_percent: Some(92),
                        error: None,
                        base_url: None,
                        token: None,
                    },
                );

                // 2. Open internal Axum HTTP Range host on 127.0.0.1:0 with per-session auth token
                match start_local_server(
                    state_cfg_for_server,
                    sidecars.clone(),
                    innertube.clone(),
                    stream.clone(),
                    mp3,
                )
                    .await
                {
                    Ok(started) => {
                        let dto = ServerConfigDto {
                            port: started.port,
                            base_url: started.base_url.clone(),
                            token: started.token.clone(),
                        };
                        *server_config.write().await = Some(dto);

                        emit_progress(
                            &handle,
                            &startup_status,
                            StartupProgress {
                                stage: "ready".to_string(),
                                status_key: "bootReady".to_string(),
                                message: "Ready".to_string(),
                                online: update_online,
                                ytdlp_version: bins.ytdlp_version,
                                latest_version: latest_ver,
                                ytdlp_updated,
                                ffmpeg_ready: bins.ffmpeg_path.is_some(),
                                js_runtime: js_label,
                                progress_percent: Some(100),
                                error: None,
                                base_url: Some(started.base_url),
                                token: Some(started.token),
                            },
                        );

                        // 3. Defer background cache maintenance & throttled engine update checks
                        //    so app launch stays fast and idle CPU stays minimal.
                        let st_clone = stream.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                            st_clone.sanitize_legacy_m4a_cache().await;
                        });
                        if bins_snapshot.ytdlp_ready {
                            let sc_bg = sidecars.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
                                sc_bg.check_for_updates_if_stale().await;
                            });
                        }
                        sidecars.spawn_periodic_updater();
                    }
                    Err(err) => {
                        emit_progress(
                            &handle,
                            &startup_status,
                            StartupProgress {
                                stage: "error".to_string(),
                                status_key: "bootServerError".to_string(),
                                message: err.clone(),
                                online: update_online,
                                ytdlp_version: bins.ytdlp_version,
                                latest_version: latest_ver,
                                ytdlp_updated,
                                ffmpeg_ready: bins.ffmpeg_path.is_some(),
                                js_runtime: js_label,
                                progress_percent: None,
                                error: Some(err),
                                base_url: None,
                                token: None,
                            },
                        );
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_startup_status,
            get_server_config,
            check_ytdlp_update_now,
            get_runtime_diagnostics,
            save_mp3_to_downloads,
            save_text_file,
            open_downloads_folder,
            get_youtube_auth_status,
            open_youtube_login,
            complete_youtube_login,
            import_youtube_cookies,
            logout_youtube,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MyMuse desktop application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prioritized_cookies_prefer_youtube_over_google() {
        let cookies = vec![
            (".youtube.com".to_string(), "SAPISID".to_string(), "yt_sap".to_string()),
            (".google.com".to_string(), "SAPISID".to_string(), "goog_sap".to_string()),
            (".google.com".to_string(), "SID".to_string(), "goog_sid".to_string()),
            ("music.youtube.com".to_string(), "SID".to_string(), "music_sid".to_string()),
            (".google.com".to_string(), "CONSENT".to_string(), "YES+1".to_string()),
        ];
        let map = extract_prioritized_youtube_cookies(cookies);
        assert_eq!(map.get("SAPISID").map(String::as_str), Some("yt_sap"));
        assert_eq!(map.get("SID").map(String::as_str), Some("music_sid"));
        assert_eq!(map.get("CONSENT").map(String::as_str), Some("YES+1"));
    }
}
