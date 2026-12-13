use crate::cache::TTLCache;
use crate::config::{is_allowed_artwork_url, AppConfig, ARTWORK_CACHE_TTL};
use crate::innertube::{
    is_valid_artist_id, InnertubeClient, SeedArtistInput, SeedTrackInput, TrackHint,
};
use crate::mp3::{normalize_bitrate, Mp3Pipeline, Mp3RequestParams};
use crate::stream::{is_valid_video_id, PrefetchMode, StreamPipeline};
use crate::updater::SidecarManager;
use crate::youtube_auth::save_session_to_disk;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use rand::rngs::OsRng;
use rand::RngCore;
use reqwest::redirect::Policy;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::{AllowOrigin, CorsLayer};
use url::Url;

#[derive(Clone)]
struct CachedArtwork {
    content_type: String,
    bytes: Bytes,
}

#[derive(Clone)]
pub struct ServerState {
    pub token: String,
    pub cfg: Arc<AppConfig>,
    pub sidecars: Arc<SidecarManager>,
    pub innertube: Arc<InnertubeClient>,
    pub stream: Arc<StreamPipeline>,
    pub mp3: Arc<Mp3Pipeline>,
    artwork_cache: Arc<TTLCache<CachedArtwork>>,
    artwork_http: Client,
}

pub struct StartedServer {
    pub port: u16,
    pub token: String,
    pub base_url: String,
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub async fn start_local_server(
    cfg: Arc<AppConfig>,
    sidecars: Arc<SidecarManager>,
    innertube: Arc<InnertubeClient>,
    stream: Arc<StreamPipeline>,
    mp3: Arc<Mp3Pipeline>,
) -> Result<StartedServer, String> {
    let token = generate_session_token();
    let artwork_http = Client::builder()
        .redirect(Policy::none())
        .tcp_nodelay(true)
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| Client::new());

    let state = ServerState {
        token: token.clone(),
        cfg,
        sidecars,
        innertube,
        stream,
        mp3,
        artwork_cache: Arc::new(TTLCache::new(48, ARTWORK_CACHE_TTL)),
        artwork_http,
    };

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin: &HeaderValue, _| {
            let Ok(s) = origin.to_str() else {
                return false;
            };
            is_allowed_origin(s)
        }))
        .allow_methods([Method::GET, Method::POST, Method::HEAD, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::RANGE,
            header::AUTHORIZATION,
            header::HeaderName::from_static("x-mymuse-token"),
        ])
        .expose_headers([
            header::CONTENT_RANGE,
            header::CONTENT_LENGTH,
            header::ACCEPT_RANGES,
            header::CONTENT_TYPE,
            header::CONTENT_DISPOSITION,
            header::ETAG,
            header::LAST_MODIFIED,
            header::HeaderName::from_static("x-mymuse-pipeline"),
            header::HeaderName::from_static("x-mymuse-codec"),
            header::HeaderName::from_static("x-mymuse-resolved-id"),
            header::HeaderName::from_static("x-mymuse-mp3-bitrate"),
            header::HeaderName::from_static("x-mymuse-mode"),
            header::HeaderName::from_static("x-mymuse-codec-mime"),
            header::HeaderName::from_static("x-mymuse-pcm-rate"),
            header::HeaderName::from_static("x-mymuse-pcm-channels"),
            header::HeaderName::from_static("x-mymuse-duration"),
            header::HeaderName::from_static("x-mymuse-seekable"),
            header::HeaderName::from_static("x-mymuse-seek-start"),
            header::HeaderName::from_static("x-mymuse-seek-applied"),
            header::HeaderName::from_static("x-mymuse-source"),
        ]);

    let app = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/search", get(search_handler))
        .route("/api/artist", get(artist_handler))
        .route("/api/album", get(album_handler))
        .route("/api/suggestions", get(suggestions_handler))
        .route("/api/explore", get(explore_handler).post(explore_post_handler))
        .route("/api/recommendations", post(recommendations_handler))
        .route("/api/recommendations/more", post(recommendations_more_handler))
        .route("/api/home-sections", get(home_sections_handler))
        .route("/api/topics/catalog", get(topics_catalog_handler))
        .route("/api/topic", get(topic_handler))
        .route("/api/hits", get(hits_handler))
        .route("/api/artists-for-you", get(artists_for_you_handler))
        .route("/api/playlist", get(playlist_handler))
        .route("/api/youtube/status", get(youtube_status_handler))
        .route("/api/youtube/sync", post(youtube_sync_handler))
        .route("/api/upnext/:video_id", get(upnext_handler))
        .route("/api/lyrics/:video_id", get(lyrics_handler))
        .route("/api/track/:video_id", get(track_info_handler))
        .route("/api/prefetch", post(prefetch_handler))
        .route("/api/stream/:video_id", get(stream_handler))
        .route("/api/download/:video_id", get(download_handler))
        .route("/api/artwork", get(artwork_handler))
        .route("/api/pipeline/stats", get(pipeline_stats_handler))
        .route("/api/cache/clear", post(cache_clear_handler))
        .route_layer(middleware::from_fn_with_state(state.clone(), auth_middleware))
        .layer(cors)
        .with_state(state);

    let addr: SocketAddr = ([127, 0, 0, 1], 0).into();
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed binding local host server on 127.0.0.1:0: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading local server port: {e}"))?
        .port();
    let base_url = format!("http://127.0.0.1:{port}");

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(StartedServer {
        port,
        token,
        base_url,
    })
}

async fn auth_middleware(
    State(state): State<ServerState>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        return next.run(req).await;
    }

    let provided = extract_auth_token(&req);
    let authorized = provided
        .as_deref()
        .is_some_and(|tok| constant_time_eq(tok.as_bytes(), state.token.as_bytes()));

    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized local session token" })),
        )
            .into_response();
    }

    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    res
}

fn extract_auth_token(req: &Request) -> Option<String> {
    if let Some(val) = req
        .headers()
        .get("x-mymuse-token")
        .and_then(|v| v.to_str().ok())
    {
        let clean = val.trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    if let Some(auth) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = auth.strip_prefix("Bearer ") {
            let clean = bearer.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    if let Some(query) = req.uri().query() {
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            if k == "token" && !v.is_empty() {
                return Some(v.into_owned());
            }
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_allowed_origin(origin: &str) -> bool {
    if origin.is_empty() || origin == "null" {
        return true;
    }
    if origin == "tauri://localhost"
        || origin == "http://tauri.localhost"
        || origin == "https://tauri.localhost"
    {
        return true;
    }
    if let Ok(parsed) = Url::parse(origin) {
        if let Some(host) = parsed.host_str() {
            return matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
        }
    }
    false
}

fn read_str(raw: Option<&String>, max_len: usize) -> String {
    raw.map(|s| s.trim().chars().take(max_len).collect())
        .unwrap_or_default()
}

fn read_id_list(raw: Option<&String>, max_items: usize) -> Vec<String> {
    let Some(s) = raw else {
        return vec![];
    };
    s.split(',')
        .map(str::trim)
        .filter(|id| is_valid_video_id(id))
        .take(max_items)
        .map(str::to_string)
        .collect()
}

async fn health_handler(State(state): State<ServerState>) -> impl IntoResponse {
    let (stats, mp3_cache, bins) = tokio::join!(
        state.stream.get_stats(),
        state.mp3.get_stats(),
        state.sidecars.binaries.read()
    );
    Json(json!({
        "ok": true,
        "ffmpegReady": bins.ffmpeg_path.is_some(),
        "ytdlpWorkerRunning": stats.worker_running,
        "ytdlpVersion": bins.ytdlp_version,
        "jsRuntime": bins.js_runtime.as_ref().map(|j| j.kind.cli_name()),
        "audioCacheBytes": stats.audio_disk_cache.total_bytes,
        "audioCacheFiles": stats.audio_disk_cache.files,
        "mp3CacheBytes": mp3_cache.total_bytes,
        "mp3CacheFiles": mp3_cache.files,
    }))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    cursor: Option<String>,
}

async fn search_handler(
    State(state): State<ServerState>,
    Query(params): Query<SearchQuery>,
) -> Response {
    let query = read_str(params.q.as_ref(), 140);
    let search_type = {
        let t = read_str(params.kind.as_ref(), 20);
        if t.is_empty() {
            "all".to_string()
        } else {
            t
        }
    };
    let cursor = read_str(params.cursor.as_ref(), 64);

    if query.is_empty() && cursor.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing search query" })),
        )
            .into_response();
    }

    match state
        .innertube
        .search_music(&query, &search_type, &cursor)
        .await
    {
        Ok(res) => Json(json!({
            "tracks": res.tracks,
            "youtube": res.tracks,
            "nextCursor": res.next_cursor,
            "hasMore": res.has_more,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Search failed: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct ArtistQuery {
    id: Option<String>,
    name: Option<String>,
    cursor: Option<String>,
}

async fn artist_handler(
    State(state): State<ServerState>,
    Query(params): Query<ArtistQuery>,
) -> Response {
    let id = read_str(params.id.as_ref(), 64);
    let name = read_str(params.name.as_ref(), 140);
    let cursor = read_str(params.cursor.as_ref(), 64);

    if id.is_empty() && name.is_empty() && cursor.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing artist information" })),
        )
            .into_response();
    }

    if !id.is_empty() && !is_valid_artist_id(&id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid artist ID" })),
        )
            .into_response();
    }

    match state
        .innertube
        .get_artist_profile(&id, &name, &cursor)
        .await
    {
        Ok(res) => Json(res).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "Could not load artist tracks" })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct AlbumQuery {
    id: Option<String>,
}

async fn album_handler(
    State(state): State<ServerState>,
    Query(params): Query<AlbumQuery>,
) -> Response {
    let id = read_str(params.id.as_ref(), 96);
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing album ID" })),
        )
            .into_response();
    }
    match state.innertube.get_album_profile(&id).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Could not load album: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct SuggestionsQuery {
    q: Option<String>,
}

async fn suggestions_handler(
    State(state): State<ServerState>,
    Query(params): Query<SuggestionsQuery>,
) -> impl IntoResponse {
    let query = read_str(params.q.as_ref(), 100);
    if query.is_empty() {
        return Json(json!({ "suggestions": [] }));
    }
    let suggestions = state.innertube.get_search_suggestions(&query).await;
    Json(json!({ "suggestions": suggestions }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ExploreBody {
    history: Option<Vec<SeedTrackInput>>,
    likes: Option<Vec<SeedTrackInput>>,
    vibes: Option<Vec<String>>,
    skipped_ids: Option<Vec<String>>,
    recent_shown_ids: Option<Vec<String>>,
    refresh: Option<bool>,
    cursor: Option<String>,
}

async fn explore_handler(State(state): State<ServerState>) -> Response {
    match state.innertube.get_explore_feed().await {
        Ok(tracks) => Json(json!({ "tracks": tracks, "nextCursor": Value::Null, "hasMore": false })).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "Could not load explore feed" })),
        )
            .into_response(),
    }
}

async fn explore_post_handler(
    State(state): State<ServerState>,
    Json(body): Json<ExploreBody>,
) -> Response {
    let history: Vec<SeedTrackInput> = body.history.unwrap_or_default().into_iter().take(60).collect();
    let likes: Vec<SeedTrackInput> = body.likes.unwrap_or_default().into_iter().take(60).collect();
    let vibes = sanitize_string_list(body.vibes, 60, 24);
    let skipped_ids: Vec<String> = body
        .skipped_ids
        .unwrap_or_default()
        .into_iter()
        .filter(|id| is_valid_video_id(id))
        .take(80)
        .collect();
    let recent_shown_ids: Vec<String> = body
        .recent_shown_ids
        .unwrap_or_default()
        .into_iter()
        .filter(|id| is_valid_video_id(id))
        .take(120)
        .collect();
    let refresh = body.refresh.unwrap_or(false);
    let cursor = read_str(body.cursor.as_ref(), 64);

    match state
        .innertube
        .get_personalized_explore(
            &history,
            &likes,
            &vibes,
            &skipped_ids,
            &recent_shown_ids,
            refresh,
            &cursor,
        )
        .await
    {
        Ok(res) => Json(json!({
            "tracks": res.tracks,
            "nextCursor": res.next_cursor,
            "hasMore": res.has_more,
        }))
        .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "Could not load explore feed" })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RecommendationsBody {
    history: Option<Vec<SeedTrackInput>>,
    likes: Option<Vec<SeedTrackInput>>,
    followed_artists: Option<Vec<SeedArtistInput>>,
    vibes: Option<Vec<String>>,
    custom_topics: Option<Vec<String>>,
    hidden_topics: Option<Vec<String>>,
    skipped_ids: Option<Vec<String>>,
    recent_shown_ids: Option<Vec<String>>,
    refresh: Option<bool>,
    fast: Option<bool>,
    limit: Option<usize>,
}

fn sanitize_string_list(raw: Option<Vec<String>>, max_len: usize, max_items: usize) -> Vec<String> {
    raw.unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().chars().take(max_len).collect::<String>())
        .filter(|s| !s.is_empty())
        .take(max_items)
        .collect()
}

async fn recommendations_handler(
    State(state): State<ServerState>,
    Json(body): Json<RecommendationsBody>,
) -> impl IntoResponse {
    let history: Vec<SeedTrackInput> = body.history.unwrap_or_default().into_iter().take(80).collect();
    let likes: Vec<SeedTrackInput> = body.likes.unwrap_or_default().into_iter().take(80).collect();
    let followed_artists: Vec<SeedArtistInput> = body
        .followed_artists
        .unwrap_or_default()
        .into_iter()
        .take(80)
        .collect();
    let vibes = sanitize_string_list(body.vibes, 60, 24);
    let custom_topics = sanitize_string_list(body.custom_topics, 40, 48);
    let hidden_topics = sanitize_string_list(body.hidden_topics, 40, 64);
    let skipped_ids: Vec<String> = body
        .skipped_ids
        .unwrap_or_default()
        .into_iter()
        .filter(|id| is_valid_video_id(id))
        .take(80)
        .collect();
    let recent_shown_ids: Vec<String> = body
        .recent_shown_ids
        .unwrap_or_default()
        .into_iter()
        .filter(|id| is_valid_video_id(id))
        .take(120)
        .collect();
    let refresh = body.refresh.unwrap_or(false);
    let fast = body.fast.unwrap_or(false);
    let limit = body.limit.unwrap_or(18).clamp(8, 30);

    let recs = state
        .innertube
        .get_smart_recommendations(
            &history,
            &likes,
            &followed_artists,
            &vibes,
            &custom_topics,
            &hidden_topics,
            &skipped_ids,
            &recent_shown_ids,
            refresh,
            fast,
            limit,
        )
        .await;
    Json(recs)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SmartMoreBody {
    cursor: Option<String>,
    limit: Option<usize>,
}

async fn recommendations_more_handler(
    State(state): State<ServerState>,
    Json(body): Json<SmartMoreBody>,
) -> Response {
    let cursor = read_str(body.cursor.as_ref(), 64);
    if cursor.is_empty() {
        return Json(json!({ "tracks": [], "nextCursor": Value::Null, "hasMore": false }))
            .into_response();
    }
    let limit = body.limit.unwrap_or(12).clamp(4, 24);
    match state.innertube.continue_smart_recommendations(&cursor, limit).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Recommendations load failed: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct HomeSectionsQuery {
    cursor: Option<String>,
    refresh: Option<String>,
}

async fn home_sections_handler(
    State(state): State<ServerState>,
    Query(params): Query<HomeSectionsQuery>,
) -> Response {
    let cursor = read_str(params.cursor.as_ref(), 64);
    let refresh = matches!(
        params.refresh.as_deref(),
        Some("1") | Some("true") | Some("yes")
    );
    match state.innertube.get_home_sections_page(&cursor, refresh).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Home sections load failed: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct TopicsCatalogQuery {
    offset: Option<usize>,
    exclude: Option<String>,
    hidden: Option<String>,
}

async fn topics_catalog_handler(
    State(state): State<ServerState>,
    Query(params): Query<TopicsCatalogQuery>,
) -> impl IntoResponse {
    let offset = params.offset.unwrap_or(0).min(200);
    let split_clean = |opt: Option<&String>| -> Vec<String> {
        opt.map(|s| {
            s.split(',')
                .map(|x| x.trim().chars().take(60).collect::<String>())
                .filter(|x| !x.is_empty())
                .take(100)
                .collect()
        })
        .unwrap_or_default()
    };
    let exclude = split_clean(params.exclude.as_ref());
    let hidden = split_clean(params.hidden.as_ref());
    let page = state
        .innertube
        .get_topics_catalog_page(offset, &exclude, &hidden)
        .await;
    Json(page)
}

#[derive(Deserialize)]
struct TopicQuery {
    id: Option<String>,
    q: Option<String>,
    params: Option<String>,
    cursor: Option<String>,
    skipped: Option<String>,
    refresh: Option<String>,
}

async fn topic_handler(
    State(state): State<ServerState>,
    Query(params): Query<TopicQuery>,
) -> Response {
    let id = read_str(params.id.as_ref(), 64);
    let query = read_str(params.q.as_ref(), 80);
    let browse_params = read_str(params.params.as_ref(), 160);
    let cursor = read_str(params.cursor.as_ref(), 64);
    if id.is_empty() && query.is_empty() && browse_params.is_empty() && cursor.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing topic identifier" })),
        )
            .into_response();
    }
    let skipped_ids = read_id_list(params.skipped.as_ref(), 80);
    let refresh = matches!(
        params.refresh.as_deref(),
        Some("1") | Some("true") | Some("yes")
    );
    match state
        .innertube
        .get_topic_tracks(&id, &query, &browse_params, &cursor, &skipped_ids, refresh)
        .await
    {
        Ok(page) => Json(page).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Topic load failed: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PlaylistQuery {
    id: Option<String>,
    cursor: Option<String>,
}

async fn playlist_handler(
    State(state): State<ServerState>,
    Query(params): Query<PlaylistQuery>,
) -> Response {
    let id = read_str(params.id.as_ref(), 100);
    let cursor = read_str(params.cursor.as_ref(), 64);
    if id.is_empty() && cursor.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing playlist ID" })),
        )
            .into_response();
    }
    match state.innertube.get_playlist_page(&id, &cursor).await {
        Ok(page) => Json(page).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Playlist load failed: {err}") })),
        )
            .into_response(),
    }
}

async fn youtube_status_handler(State(state): State<ServerState>) -> impl IntoResponse {
    Json(state.innertube.get_youtube_auth_status().await)
}

async fn youtube_sync_handler(State(state): State<ServerState>) -> Response {
    match state.innertube.sync_youtube_library().await {
        Ok(res) => {
            if let Some(sess) = state.innertube.get_youtube_auth_session().await {
                let _ = save_session_to_disk(&state.cfg.youtube_session_path(), &sess);
            }
            Json(res).into_response()
        }
        Err(err) => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CursorQuery {
    cursor: Option<String>,
}

async fn hits_handler(
    State(state): State<ServerState>,
    Query(params): Query<CursorQuery>,
) -> Response {
    let cursor = read_str(params.cursor.as_ref(), 64);
    if cursor.is_empty() {
        return Json(json!({ "tracks": [], "nextCursor": Value::Null, "hasMore": false })).into_response();
    }
    match state.innertube.continue_todays_hits(&cursor).await {
        Ok(res) => Json(json!({
            "tracks": res.tracks,
            "nextCursor": res.next_cursor,
            "hasMore": res.has_more,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Hits load failed: {err}") })),
        )
            .into_response(),
    }
}

async fn artists_for_you_handler(
    State(state): State<ServerState>,
    Query(params): Query<CursorQuery>,
) -> Response {
    let cursor = read_str(params.cursor.as_ref(), 64);
    if cursor.is_empty() {
        return Json(json!({ "artists": [], "nextCursor": Value::Null, "hasMore": false })).into_response();
    }
    match state.innertube.continue_artists_for_you(&cursor).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Artists load failed: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct UpNextQuery {
    exclude: Option<String>,
    skipped: Option<String>,
    limit: Option<usize>,
}

async fn upnext_handler(
    State(state): State<ServerState>,
    Path(video_id): Path<String>,
    Query(params): Query<UpNextQuery>,
) -> Response {
    if !is_valid_video_id(&video_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid track ID" })),
        )
            .into_response();
    }

    let exclude_ids = read_id_list(params.exclude.as_ref(), 80);
    let skipped_ids = read_id_list(params.skipped.as_ref(), 50);
    let limit = params.limit.unwrap_or(25).clamp(5, 40);

    match state
        .innertube
        .get_up_next_queue(&video_id, &exclude_ids, &skipped_ids, limit)
        .await
    {
        Ok(tracks) => Json(json!({ "seedId": video_id, "tracks": tracks })).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "Could not load up next queue" })),
        )
            .into_response(),
    }
}

async fn lyrics_handler(
    State(state): State<ServerState>,
    Path(video_id): Path<String>,
) -> Response {
    if !is_valid_video_id(&video_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid track ID" })),
        )
            .into_response();
    }
    let result = state.innertube.get_lyrics(&video_id).await;
    Json(result).into_response()
}

#[derive(Deserialize)]
struct TrackQuery {
    format: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    duration: Option<u64>,
    reload: Option<u8>,
    mse: Option<u8>,
    pcm: Option<u8>,
    pcm_ok: Option<u8>,
    sr: Option<u32>,
    seek: Option<u64>,
}

async fn track_info_handler(
    State(state): State<ServerState>,
    Path(video_id): Path<String>,
    headers: HeaderMap,
    Query(params): Query<TrackQuery>,
) -> Response {
    if !is_valid_video_id(&video_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid track ID" })),
        )
            .into_response();
    }

    let format_pref = {
        let f = read_str(params.format.as_ref(), 16);
        if f.is_empty() {
            "aac".to_string()
        } else {
            f
        }
    };
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let preferred_codec = crate::stream::detect_preferred_codec(&format_pref, ua);

    let hint = TrackHint {
        title: params.title.filter(|s| !s.trim().is_empty()),
        artist: params.artist.filter(|s| !s.trim().is_empty()),
        duration_seconds: params.duration,
    };

    match state
        .stream
        .get_cached_track_info(&video_id, preferred_codec, &format_pref, &hint)
        .await
    {
        Ok(resolved) => Json(json!({
            "id": resolved.original_id,
            "resolvedId": resolved.resolved_id,
            "usedFallback": resolved.used_fallback,
            "source": resolved.client_used,
            "title": resolved.title,
            "artist": resolved.artist,
            "duration": resolved.duration,
            "acodec": resolved.acodec,
            "abr": resolved.abr,
            "asr": resolved.asr,
            "ext": resolved.ext,
            "mimeType": resolved.mime_type,
            "totalSize": resolved.total_size,
        }))
        .into_response(),
        Err(err) => (err.status, Json(json!({ "error": err.message }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PrefetchHintBody {
    title: Option<String>,
    artist: Option<String>,
    duration_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PrefetchBody {
    ids: Option<Vec<String>>,
    video_id: Option<String>,
    resolve_ids: Option<Vec<String>>,
    format: Option<String>,
    hints: Option<HashMap<String, PrefetchHintBody>>,
    hint: Option<PrefetchHintBody>,
}

async fn prefetch_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<PrefetchBody>,
) -> impl IntoResponse {
    let full_ids: Vec<String> = match body.ids {
        Some(list) => list,
        None => body.video_id.into_iter().collect(),
    };
    let resolve_ids = body.resolve_ids.unwrap_or_default();
    let format_pref = body
        .format
        .as_deref()
        .map(|s| s.chars().take(16).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "auto".to_string());
    let hints = body.hints.unwrap_or_default();
    let default_hint = body.hint.unwrap_or_default();
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let mut queued = 0usize;
    for id in full_ids.into_iter().take(3) {
        let h = hints.get(&id).unwrap_or(&default_hint);
        let hint = TrackHint {
            title: h.title.clone(),
            artist: h.artist.clone(),
            duration_seconds: h.duration_seconds,
        };
        if state
            .stream
            .prefetch_track(&id, &format_pref, ua, hint, PrefetchMode::Full)
        {
            queued += 1;
        }
    }

    for id in resolve_ids.into_iter().take(5) {
        let hint = if let Some(h) = hints.get(&id) {
            TrackHint {
                title: h.title.clone(),
                artist: h.artist.clone(),
                duration_seconds: h.duration_seconds,
            }
        } else {
            TrackHint::default()
        };
        if state
            .stream
            .prefetch_track(&id, &format_pref, ua, hint, PrefetchMode::Resolve)
        {
            queued += 1;
        }
    }

    Json(json!({ "queued": queued }))
}

async fn stream_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    Path(video_id): Path<String>,
    Query(params): Query<TrackQuery>,
) -> Response {
    if !is_valid_video_id(&video_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid track ID" })),
        )
            .into_response();
    }

    let format_pref = {
        let f = read_str(params.format.as_ref(), 16);
        if f.is_empty() {
            "aac".to_string()
        } else {
            f
        }
    };
    let force_reload = params.reload == Some(1);
    let hint = TrackHint {
        title: params.title.filter(|s| !s.trim().is_empty()),
        artist: params.artist.filter(|s| !s.trim().is_empty()),
        duration_seconds: params.duration,
    };

    match state
        .stream
        .stream_audio(
            &method,
            &headers,
            &video_id,
            &format_pref,
            &hint,
            force_reload,
            params.mse == Some(1),
            params.pcm == Some(1),
            params.pcm_ok == Some(1),
            params.sr,
            params.seek.unwrap_or(0),
        )
        .await
    {
        Ok(res) => res,
        Err(err) => (err.status, Json(json!({ "error": err.message }))).into_response(),
    }
}

#[derive(Deserialize)]
struct DownloadQuery {
    bitrate: Option<u16>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    thumbnail: Option<String>,
}

async fn download_handler(
    State(state): State<ServerState>,
    Path(video_id): Path<String>,
    Query(params): Query<DownloadQuery>,
) -> Response {
    if !is_valid_video_id(&video_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid track ID" })),
        )
            .into_response();
    }

    let safe_thumb = params
        .thumbnail
        .as_ref()
        .map(|s| s.trim().chars().take(400).collect::<String>())
        .filter(|u| is_allowed_artwork_url(u));

    let req_params = Mp3RequestParams {
        video_id,
        bitrate: normalize_bitrate(params.bitrate),
        title: params
            .title
            .map(|s| s.trim().chars().take(160).collect())
            .filter(|s: &String| !s.is_empty()),
        artist: params
            .artist
            .map(|s| s.trim().chars().take(120).collect())
            .filter(|s: &String| !s.is_empty()),
        album: params
            .album
            .map(|s| s.trim().chars().take(120).collect())
            .filter(|s: &String| !s.is_empty()),
        thumbnail: safe_thumb,
    };

    match state.mp3.download_mp3_response(&req_params).await {
        Ok(res) => res,
        Err(err) => (err.status, Json(json!({ "error": err.message }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ArtworkQuery {
    url: Option<String>,
}

async fn artwork_handler(
    State(state): State<ServerState>,
    Query(params): Query<ArtworkQuery>,
) -> Response {
    let url = read_str(params.url.as_ref(), 500);
    if !is_allowed_artwork_url(&url) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid artwork URL" })),
        )
            .into_response();
    }

    if let Some(cached) = state.artwork_cache.get(&url) {
        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&cached.content_type) {
            headers.insert(header::CONTENT_TYPE, v);
        }
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=86400"),
        );
        return (StatusCode::OK, headers, Body::from(cached.bytes)).into_response();
    }

    let Ok(upstream) = state.artwork_http.get(&url).send().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = upstream.status();
    if !status.is_success() {
        let code = if status.is_redirection() {
            StatusCode::FORBIDDEN
        } else {
            status
        };
        return code.into_response();
    }

    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .split(';')
        .next()
        .unwrap_or("image/jpeg")
        .trim()
        .to_ascii_lowercase();

    if !matches!(
        content_type.as_str(),
        "image/jpeg" | "image/jpg" | "image/png" | "image/webp" | "image/gif"
    ) {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }

    let Ok(bytes) = upstream.bytes().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if bytes.len() > 5 * 1024 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

    state.artwork_cache.set(
        url,
        CachedArtwork {
            content_type: content_type.clone(),
            bytes: bytes.clone(),
        },
    );

    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    (StatusCode::OK, headers, Body::from(bytes)).into_response()
}

async fn pipeline_stats_handler(State(state): State<ServerState>) -> impl IntoResponse {
    let (stream_stats, mp3_disk) = tokio::join!(state.stream.get_stats(), state.mp3.get_stats());
    let mut val = serde_json::to_value(stream_stats).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut map) = val {
        map.insert(
            "mp3DiskCache".to_string(),
            serde_json::to_value(mp3_disk).unwrap_or(Value::Null),
        );
    }
    Json(val)
}

async fn cache_clear_handler(State(state): State<ServerState>) -> impl IntoResponse {
    let (audio_res, mp3_res) = tokio::join!(
        state.stream.clear_audio_cache(),
        state.mp3.clear_mp3_cache()
    );
    state.innertube.clear_metadata_caches();
    state.artwork_cache.clear();

    let (stream_stats, mp3_disk) = tokio::join!(state.stream.get_stats(), state.mp3.get_stats());
    Json(json!({
        "ok": true,
        "deletedFiles": audio_res.deleted_files + mp3_res.deleted_files,
        "freedBytes": audio_res.freed_bytes + mp3_res.freed_bytes,
        "audioCacheBytes": stream_stats.audio_disk_cache.total_bytes,
        "audioCacheFiles": stream_stats.audio_disk_cache.files,
        "mp3CacheBytes": mp3_disk.total_bytes,
        "mp3CacheFiles": mp3_disk.files,
    }))
}
