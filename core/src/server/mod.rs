use axum::{
    routing::{post, get},
    Router, Json,
    extract::{State, Request},
    middleware::{self, Next},
    response::{Response, IntoResponse},
    http::{StatusCode, HeaderValue, Method},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use crate::manager::{DownloadManager, ChecksumReq, ChecksumRes, DbItem};
use crate::job::JobStatus;
use crate::settings::{AppSettings, QueueConfig};

#[derive(Deserialize)]
pub struct AddDownloadReq {
    pub url: String,
    pub file_name: String,
    pub save_path: String,
    pub start_immediately: bool,
    pub queue: String,
    #[serde(default)]
    pub torrent_mode: bool,
    #[serde(default)]
    pub only_files: Option<Vec<usize>>,
    #[serde(default)]
    pub initial_peers: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct TorrentInspectReq {
    pub url: String,
    #[serde(default)]
    pub initial_peers: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct TorrentSelectFilesReq {
    pub id: u64,
    pub only_files: Vec<usize>,
}

#[derive(Deserialize)]
pub struct BatchAddReq {
    pub items: Vec<AddDownloadReq>,
}

#[derive(Deserialize)]
pub struct JobDeleteReq {
    pub id: u64,
    pub delete_from_disk: Option<bool>,
}

#[derive(Deserialize)]
pub struct JobActionReq {
    pub id: u64,
}

#[derive(Deserialize)]
pub struct QueueToggleReq {
    pub queue_id: String,
    pub running: bool,
}

#[derive(Deserialize)]
pub struct QueueReorderReq {
    pub queue_id: String,
    pub item_ids: Vec<u64>,
}

#[derive(Deserialize)]
pub struct QueueMoveReq {
    pub item_id: u64,
    pub queue: String,
}

#[derive(Deserialize)]
pub struct QueueActionPayload {
    pub queue_id: String,
}

#[derive(Deserialize)]
pub struct SpeedLimitReq {
    pub id: u64,
    pub speed_limit: u64,
}

#[derive(Serialize)]
pub struct AddDownloadRes {
    pub id: u64,
}

/// Security middleware enforcing Host binding and blocking arbitrary web cross-origin requests
async fn security_headers_middleware(req: Request, next: Next) -> Result<Response, StatusCode> {
    // 1. Host header validation to guard against DNS rebinding
    if let Some(host) = req.headers().get("host").and_then(|h| h.to_str().ok()) {
        let host_name = host.split(':').next().unwrap_or(host);
        if host_name != "127.0.0.1" && host_name != "localhost" && host_name != "[::1]" {
            return Err(StatusCode::FORBIDDEN);
        }
    }

    // 2. Origin validation: Block web-to-localhost cross-origin requests
    let origin_owned = req.headers().get("origin")
        .and_then(|h| h.to_str().ok())
        .map(|s| s.to_string());

    if let Some(ref origin) = origin_owned {
        let is_allowed = origin.starts_with("chrome-extension://")
            || origin.starts_with("moz-extension://")
            || origin.starts_with("extension://")
            || origin.starts_with("http://127.0.0.1")
            || origin.starts_with("http://localhost");

        if !is_allowed {
            return Err(StatusCode::FORBIDDEN);
        }
    }

    // Handle preflight OPTIONS requests
    if req.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let res_headers = response.headers_mut();
        if let Some(ref origin) = origin_owned {
            if let Ok(val) = HeaderValue::from_str(origin) {
                res_headers.insert("Access-Control-Allow-Origin", val);
            }
        }
        res_headers.insert("Access-Control-Allow-Methods", HeaderValue::from_static("GET, POST, OPTIONS"));
        res_headers.insert("Access-Control-Allow-Headers", HeaderValue::from_static("Content-Type, Authorization, X-Requested-With, X-API-Key"));
        res_headers.insert("Access-Control-Allow-Private-Network", HeaderValue::from_static("true"));
        return Ok(response);
    }

    let mut response = next.run(req).await;

    // Attach CORS headers for allowed caller origins
    if let Some(ref origin) = origin_owned {
        if let Ok(val) = HeaderValue::from_str(origin) {
            response.headers_mut().insert("Access-Control-Allow-Origin", val);
        }
    }
    response.headers_mut().insert("Access-Control-Allow-Methods", HeaderValue::from_static("GET, POST, OPTIONS"));
    response.headers_mut().insert("Access-Control-Allow-Headers", HeaderValue::from_static("Content-Type, Authorization, X-Requested-With, X-API-Key"));
    response.headers_mut().insert("Access-Control-Allow-Private-Network", HeaderValue::from_static("true"));

    Ok(response)
}

/// Enforces API Key verification for browser extension requests when enabled in settings
async fn api_key_middleware(
    State(manager): State<DownloadManager>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if req.method() == Method::OPTIONS {
        return Ok(next.run(req).await);
    }

    let settings = manager.settings_manager.get().await;
    if settings.api_key_enabled && !settings.api_key.trim().is_empty() {
        let expected_key = settings.api_key.trim();
        let origin = req.headers().get("origin").and_then(|h| h.to_str().ok());
        let is_extension = origin.map(|o| {
            o.starts_with("chrome-extension://")
                || o.starts_with("moz-extension://")
                || o.starts_with("extension://")
        }).unwrap_or(false);

        let mut key_valid = false;
        if let Some(val) = req.headers().get("x-api-key").and_then(|h| h.to_str().ok()) {
            if val == expected_key {
                key_valid = true;
            }
        }
        if !key_valid {
            if let Some(val) = req.headers().get("authorization").and_then(|h| h.to_str().ok()) {
                let token = val.strip_prefix("Bearer ").unwrap_or(val).trim();
                if token == expected_key {
                    key_valid = true;
                }
            }
        }

        if is_extension && !key_valid {
            return Err(StatusCode::UNAUTHORIZED);
        }
    }

    Ok(next.run(req).await)
}

fn create_reuse_listener(addr: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    // DO NOT use SO_REUSEADDR on Windows TCP Listeners, it breaks the TCP stack
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    tokio::net::TcpListener::from_std(socket.into())
}

pub async fn start_server(manager: DownloadManager) {
    let config_dir = crate::settings::resolve_config_path("database.json")
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    // Acquire exclusive profile ownership BEFORE binding, loading DB, or launching workers.
    let owner_guard = match crate::owner::ProfileOwnerGuard::acquire(&config_dir, 0) {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("FoxLoader refusing to start duplicate owner: {err}");
            return;
        }
    };

    #[cfg(feature = "test-harness")]
    let listener = {
        // Keep the OS-assigned port reserved until the test process exits.
        let listener = create_reuse_listener(([127, 0, 0, 1], 0).into()).unwrap();
        manager.settings_manager.settings.write().await.port = listener.local_addr().unwrap().port();
        listener
    };
    #[cfg(not(feature = "test-harness"))]
    let listener = match bind_configured_port(manager.settings_manager.get().await.port).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("FoxLoader failed to bind HTTP listener before worker startup: {err}");
            return;
        }
    };

    let bound_port = listener.local_addr().expect("bound listener address").port();
    if let Err(err) = owner_guard.update_port(bound_port) {
        eprintln!("FoxLoader failed to publish owner port {bound_port}: {err}");
        return;
    }

    manager.load_db().await;
    manager.start_background_workers();

    let app = Router::new()
        .route("/add", post(add_handler))
        .route("/batch_add", post(batch_add_handler))
        .route("/add_interactive", post(add_interactive_handler))
        .route("/pop_interactive", get(pop_interactive_handler))
        .route("/add_batch_interactive", post(add_batch_interactive_handler))
        .route("/pop_batch_interactive", get(pop_batch_interactive_handler))
        .route("/pause", post(pause_handler))
        .route("/pause_all", post(pause_all_handler))
        .route("/resume", post(resume_handler))
        .route("/delete", post(delete_handler))
        .route("/delete_completed", post(delete_completed_handler))
        .route("/status", get(status_handler))
        .route("/settings", get(get_settings_handler).post(update_settings_handler))
        .route("/queues", get(get_queues_handler))
        .route("/queue_toggle", post(queue_toggle_handler))
        .route("/queue_start", post(queue_start_handler))
        .route("/queue_stop", post(queue_stop_handler))
        .route("/queue_empty", post(queue_empty_handler))
        .route("/queue_reorder", post(queue_reorder_handler))
        .route("/queue_move", post(queue_move_handler))
        .route("/speed_limit", post(speed_limit_handler))
        .route("/verify_checksum", post(verify_checksum_handler))
        .route("/export_json", get(export_json_handler))
        .route("/import_json", post(import_json_handler))
        .route("/extract", post(extract_handler))
        .route("/torrent/inspect", post(torrent_inspect_handler))
        .route("/torrent/select_files", post(torrent_select_files_handler))
        .layer(middleware::from_fn_with_state(manager.clone(), api_key_middleware))
        .layer(middleware::from_fn(security_headers_middleware))
        .with_state(manager.clone());

    eprintln!("FoxLoader Server running on http://127.0.0.1:{}", bound_port);
    let _ = axum::serve(listener, app).await;
    drop(owner_guard);
}

#[cfg(not(feature = "test-harness"))]
async fn bind_configured_port(configured_port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let target_port = if configured_port >= 1024 { configured_port } else { 2764 };
    let addr = SocketAddr::from(([127, 0, 0, 1], target_port));

    match create_reuse_listener(addr) {
        Ok(l) => Ok(l),
        Err(first_err) => {
            if target_port == 2764 {
                return Err(first_err);
            }
            let fallback_addr = SocketAddr::from(([127, 0, 0, 1], 2764));
            create_reuse_listener(fallback_addr)
        }
    }
}

fn parse_peer_addrs(raw: Option<Vec<String>>) -> Vec<SocketAddr> {
    raw.unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.trim().parse::<SocketAddr>().ok())
        .collect()
}

async fn add_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<AddDownloadReq>,
) -> Response {
    let peers = parse_peer_addrs(payload.initial_peers);
    match manager
        .add_download_with_options(
            payload.url,
            payload.file_name,
            payload.save_path,
            payload.start_immediately,
            payload.queue,
            payload.torrent_mode,
            payload.only_files,
            peers,
        )
        .await
    {
        Ok(id) => Json(AddDownloadRes { id }).into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn batch_add_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<BatchAddReq>,
) -> Response {
    let mut ids = Vec::new();
    for item in payload.items {
        let peers = parse_peer_addrs(item.initial_peers);
        match manager
            .add_download_with_options(
                item.url,
                item.file_name,
                item.save_path,
                item.start_immediately,
                item.queue,
                item.torrent_mode,
                item.only_files,
                peers,
            )
            .await
        {
            Ok(id) => ids.push(id),
            Err(msg) => return (StatusCode::NOT_FOUND, msg).into_response(),
        }
    }
    Json(ids).into_response()
}

async fn torrent_inspect_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<TorrentInspectReq>,
) -> Response {
    let peers = parse_peer_addrs(payload.initial_peers);
    match manager
        .torrent_engine
        .inspect_torrent(&payload.url, &peers)
        .await
    {
        Ok(res) => Json(res).into_response(),
        Err(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
    }
}

async fn torrent_select_files_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<TorrentSelectFilesReq>,
) -> Response {
    match manager
        .select_torrent_files(payload.id, payload.only_files)
        .await
    {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
    }
}

async fn add_interactive_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<crate::manager::InteractiveReq>,
) -> &'static str {
    manager.push_interactive(payload).await;
    "OK"
}

async fn pop_interactive_handler(
    State(manager): State<DownloadManager>,
) -> Json<Option<crate::manager::InteractiveReq>> {
    Json(manager.pop_interactive().await)
}

async fn add_batch_interactive_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<crate::manager::BatchInteractiveReq>,
) -> &'static str {
    manager.push_batch_interactive(payload).await;
    "OK"
}

async fn pop_batch_interactive_handler(
    State(manager): State<DownloadManager>,
) -> Json<Option<crate::manager::BatchInteractiveReq>> {
    Json(manager.pop_batch_interactive().await)
}

async fn status_handler(State(manager): State<DownloadManager>) -> Json<Vec<JobStatus>> {
    let statuses = manager.get_all_status().await;
    Json(statuses)
}

async fn pause_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<JobActionReq>,
) -> Response {
    match manager.pause_job(payload.id).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn resume_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<JobActionReq>,
) -> Response {
    match manager.resume_job(payload.id).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn delete_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<JobDeleteReq>,
) -> Response {
    let delete_disk = payload.delete_from_disk.unwrap_or(false);
    match manager.delete_job(payload.id, delete_disk).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn pause_all_handler(
    State(manager): State<DownloadManager>,
) -> &'static str {
    manager.pause_all().await;
    "OK"
}

async fn delete_completed_handler(
    State(manager): State<DownloadManager>,
) -> &'static str {
    manager.delete_completed().await;
    "OK"
}

async fn get_settings_handler(
    State(manager): State<DownloadManager>,
) -> Json<AppSettings> {
    Json(manager.settings_manager.get().await)
}

async fn update_settings_handler(
    State(manager): State<DownloadManager>,
    Json(new_settings): Json<AppSettings>,
) -> Response {
    let old_port = manager.settings_manager.get().await.port;
    if new_settings.port != old_port {
        eprintln!("Port setting updated from {} to {}. Requires server restart to rebind.", old_port, new_settings.port);
    }
    let speed = new_settings.speed_limiter.clone();
    let hosts = new_settings.per_host_settings.clone();
    match manager.settings_manager.update(new_settings).await {
        Ok(()) => {
            manager.bandwidth_limiter.update_settings(&speed, &hosts).await;
            manager.torrent_engine.apply_global_speed_limit(&speed).await;
            (StatusCode::OK, "OK").into_response()
        }
        Err(e) => (StatusCode::INSUFFICIENT_STORAGE, format!("Settings save failed: {e}")).into_response(),
    }
}

async fn get_queues_handler(
    State(manager): State<DownloadManager>,
) -> Json<Vec<QueueConfig>> {
    let settings = manager.settings_manager.get().await;
    Json(settings.queues)
}

async fn queue_toggle_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueToggleReq>,
) -> Response {
    let canonical = match manager.resolve_existing_queue(&payload.queue_id).await {
        Ok(q) if !q.is_empty() => q,
        Ok(_) => return (StatusCode::NOT_FOUND, "Queue ID is required").into_response(),
        Err(msg) => return (StatusCode::NOT_FOUND, msg).into_response(),
    };
    manager.queue_engine.set_queue_running(&canonical, payload.running).await;
    if payload.running {
        manager.process_queues().await;
    }
    (StatusCode::OK, "OK").into_response()
}

async fn queue_start_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueActionPayload>,
) -> Response {
    match manager.start_queue(&payload.queue_id).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn queue_stop_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueActionPayload>,
) -> Response {
    match manager.stop_queue(&payload.queue_id).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn queue_empty_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueActionPayload>,
) -> Response {
    match manager.empty_queue(&payload.queue_id).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn queue_reorder_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueReorderReq>,
) -> Response {
    match manager.reorder_queue(&payload.queue_id, payload.item_ids).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn queue_move_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<QueueMoveReq>,
) -> Response {
    match manager.move_job_to_queue(payload.item_id, &payload.queue).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn speed_limit_handler(
    State(manager): State<DownloadManager>,
    Json(payload): Json<SpeedLimitReq>,
) -> Response {
    match manager.set_job_speed_limit(payload.id, payload.speed_limit).await {
        Ok(()) => (StatusCode::OK, "OK").into_response(),
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

async fn verify_checksum_handler(
    Json(payload): Json<ChecksumReq>,
) -> Response {
    let file_path = payload.file_path.clone();
    let algorithm = payload.algorithm.clone();
    let expected = payload.expected_hash.clone();

    let result = tokio::task::spawn_blocking(move || {
        DownloadManager::calculate_checksum(&file_path, &algorithm)
    })
    .await;

    match result {
        Ok(Ok(hash)) => {
            let matches = expected
                .as_deref()
                .map(|exp| hash.eq_ignore_ascii_case(exp.trim()));
            Json(ChecksumRes {
                file_path: payload.file_path,
                hash,
                matches,
            })
            .into_response()
        }
        Ok(Err(e)) => (
            StatusCode::NOT_FOUND,
            Json(ChecksumRes {
                file_path: payload.file_path,
                hash: format!("Error: {e}"),
                matches: Some(false),
            }),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ChecksumRes {
                file_path: payload.file_path,
                hash: format!("Error: {e}"),
                matches: Some(false),
            }),
        )
            .into_response(),
    }
}

async fn export_json_handler(
    State(manager): State<DownloadManager>,
) -> Json<Vec<JobStatus>> {
    Json(manager.get_all_status().await)
}

async fn import_json_handler(
    State(manager): State<DownloadManager>,
    Json(items): Json<Vec<DbItem>>,
) -> &'static str {
    for item in items {
        let _ = manager
            .add_download(item.url, item.file_name, item.save_path, false, item.queue)
            .await;
    }
    "OK"
}

#[derive(Deserialize)]
pub struct ExtractReq {
    pub file_path: String,
    pub output_folder: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
}

async fn extract_handler(
    Json(payload): Json<ExtractReq>,
) -> Json<crate::extract::ExtractOutcome> {
    let outcome = crate::extract::extract_archive_detailed(
        &payload.file_path,
        payload.output_folder.as_deref(),
        payload.overwrite,
    )
    .await;
    Json(outcome)
}
