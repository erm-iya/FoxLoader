//! Real BitTorrent and magnet transfer engine for FoxLoader (M7b / FEAT-008 / R10).
//! Powered by `librqbit` (Apache-2.0) and licensed under FoxLoader's MIT License.
//!
//! Design guarantees:
//! - HTTP/HTTPS `.torrent` URLs download as regular files by default unless `torrent_mode`
//!   is explicitly enabled; `magnet:?` URIs and local `.torrent` files enter this engine.
//! - Zero simulated peers or leaked background tasks (`mock_peers` is permanently removed).
//! - Piece integrity verification, selective file downloads (`only_files`), pause/resume with
//!   on-disk piece recheck after restart, download rate limits, and clean cancel teardown.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig,
    ListenerMode, ListenerOptions, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use serde::Serialize;
use tokio::sync::{Mutex, Notify, RwLock};

use crate::job::{ChunkStatus, JobState, JobStatus};
use crate::settings::SpeedLimiterSettings;

#[derive(Clone, Debug, Serialize)]
pub struct TorrentInspectFile {
    pub index: usize,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TorrentInspectRes {
    pub info_hash: String,
    pub name: String,
    pub total_bytes: u64,
    pub files: Vec<TorrentInspectFile>,
}

/// Shared lazy `librqbit::Session` host owned by `DownloadManager`.
pub struct TorrentEngine {
    session: Mutex<Option<Arc<Session>>>,
    local_only: bool,
    global_download_bps: AtomicU64,
}

impl TorrentEngine {
    pub fn new(local_only: bool) -> Self {
        Self {
            session: Mutex::new(None),
            local_only,
            global_download_bps: AtomicU64::new(0),
        }
    }

    pub fn from_env() -> Self {
        let local_only = cfg!(feature = "test-harness")
            || std::env::var("FOXLOADER_TORRENT_LOCAL_ONLY")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
        Self::new(local_only)
    }

    pub fn is_local_only(&self) -> bool {
        self.local_only
    }

    pub async fn apply_global_speed_limit(&self, limiter: &SpeedLimiterSettings) {
        let bps = if limiter.enabled && limiter.global_speed_limit > 0 {
            limiter.global_speed_limit
        } else {
            0
        };
        self.global_download_bps.store(bps, Ordering::SeqCst);
        let guard = self.session.lock().await;
        if let Some(sess) = guard.as_ref() {
            sess.ratelimits.set_download_bps(to_nonzero_u32(bps));
        }
    }

    pub async fn apply_effective_download_limit(&self, job_bps: u64) {
        let global = self.global_download_bps.load(Ordering::SeqCst);
        let effective = combine_limits(global, job_bps);
        let guard = self.session.lock().await;
        if let Some(sess) = guard.as_ref() {
            sess.ratelimits.set_download_bps(to_nonzero_u32(effective));
        }
    }

    pub async fn get_or_init_session(&self, default_output: PathBuf) -> Result<Arc<Session>, String> {
        let mut guard = self.session.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }

        let _ = std::fs::create_dir_all(&default_output);
        let global_bps = self.global_download_bps.load(Ordering::SeqCst);
        let opts = if self.local_only {
            SessionOptions {
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                fastresume: false,
                persistence: None,
                listen: None,
                connect: Some(ConnectionOptions {
                    enable_tcp: true,
                    ..Default::default()
                }),
                ratelimits: LimitsConfig {
                    download_bps: to_nonzero_u32(global_bps),
                    upload_bps: None,
                },
                client_name_and_version: Some(format!("FoxLoader {}", env!("CARGO_PKG_VERSION"))),
                ..Default::default()
            }
        } else {
            SessionOptions {
                dht: Some(DhtSessionConfig {
                    bootstrap_addrs: None,
                    port: None,
                    // Avoid writing DHT state outside the active FoxLoader profile directory.
                    persistence: None,
                }),
                disable_trackers: false,
                disable_local_service_discovery: false,
                fastresume: false,
                persistence: None,
                listen: Some(ListenerOptions {
                    mode: ListenerMode::TcpAndUtp,
                    listen_addr: ([0, 0, 0, 0], 0).into(),
                    ..Default::default()
                }),
                ratelimits: LimitsConfig {
                    download_bps: to_nonzero_u32(global_bps),
                    upload_bps: None,
                },
                client_name_and_version: Some(format!("FoxLoader {}", env!("CARGO_PKG_VERSION"))),
                ..Default::default()
            }
        };

        let sess = Session::new_with_opts(default_output, opts)
            .await
            .map_err(|e| format!("Failed initializing BitTorrent session: {e:#}"))?;
        *guard = Some(sess.clone());
        Ok(sess)
    }

    /// Inspects a `.torrent` file/URL or magnet URI using `list_only` without starting a transfer.
    pub async fn inspect_torrent(
        &self,
        source_uri: &str,
        extra_peers: &[SocketAddr],
    ) -> Result<TorrentInspectRes, String> {
        let base_dir = std::env::temp_dir().join("foxloader-torrent-inspect");
        let sess = self.get_or_init_session(base_dir).await?;
        let add_input = build_add_torrent_input(source_uri)?;
        let mut peers = parse_magnet_peers(source_uri);
        peers.extend_from_slice(extra_peers);

        let opts = AddTorrentOptions {
            list_only: true,
            overwrite: true,
            initial_peers: if peers.is_empty() { None } else { Some(peers) },
            ..Default::default()
        };

        let resp = tokio::time::timeout(
            Duration::from_secs(20),
            sess.add_torrent(add_input, Some(opts)),
        )
        .await
        .map_err(|_| "Timed out waiting for torrent metadata from peers".to_string())?
        .map_err(|e| format!("Failed inspecting torrent: {e:#}"))?;

        match resp {
            AddTorrentResponse::ListOnly(list) => {
                let mut files = Vec::new();
                let mut total_bytes = 0u64;
                for (index, fd) in list.info.iter_file_details().enumerate() {
                    let name = fd.filename.to_pathbuf().to_string_lossy().replace('\\', "/");
                    total_bytes = total_bytes.saturating_add(fd.len);
                    files.push(TorrentInspectFile {
                        index,
                        name,
                        size: fd.len,
                    });
                }
                let name = list
                    .info
                    .name()
                    .map(|n| n.into_owned())
                    .unwrap_or_else(|| list.info_hash.as_string());
                Ok(TorrentInspectRes {
                    info_hash: list.info_hash.as_string(),
                    name,
                    total_bytes,
                    files,
                })
            }
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => {
                let mut files = Vec::new();
                let mut total_bytes = 0u64;
                let _ = h.with_metadata(|m| {
                    for (index, fi) in m.file_infos.iter().enumerate() {
                        total_bytes = total_bytes.saturating_add(fi.len);
                        files.push(TorrentInspectFile {
                            index,
                            name: fi.relative_filename.to_string_lossy().replace('\\', "/"),
                            size: fi.len,
                        });
                    }
                });
                Ok(TorrentInspectRes {
                    info_hash: h.info_hash().as_string(),
                    name: h.name().unwrap_or_else(|| h.info_hash().as_string()),
                    total_bytes,
                    files,
                })
            }
        }
    }
}

#[derive(Clone)]
pub struct TorrentDownloadJob {
    pub id: u64,
    pub magnet_uri: String,
    pub info_hash: String,
    pub file_name: String,
    pub save_path: String,
    pub queue_name: Arc<RwLock<String>>,
    pub only_files: Arc<RwLock<Option<Vec<usize>>>>,
    pub initial_peers: Vec<SocketAddr>,
    pub total_size: Arc<RwLock<Option<u64>>>,
    pub downloaded: Arc<RwLock<u64>>,
    pub peers_count: Arc<RwLock<usize>>,
    pub pieces_total: Arc<RwLock<usize>>,
    pub pieces_completed: Arc<RwLock<usize>>,
    pub state: Arc<RwLock<JobState>>,
    pub status_text: Arc<RwLock<String>>,
    pub is_paused: Arc<AtomicBool>,
    pub deferred: Arc<AtomicBool>,
    pub manual_pause: Arc<AtomicBool>,
    pub job_speed_limit: Arc<AtomicU64>,
    pub run_id: Arc<AtomicU64>,
    cancel_notify: Arc<Notify>,
    engine: Arc<TorrentEngine>,
    handle: Arc<RwLock<Option<Arc<ManagedTorrent>>>>,
}

impl TorrentDownloadJob {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        source_uri: String,
        file_name: String,
        save_path: String,
        queue_name: String,
        only_files: Option<Vec<usize>>,
        extra_peers: Vec<SocketAddr>,
        engine: Arc<TorrentEngine>,
    ) -> Self {
        let (info_hash, parsed_name) = parse_magnet_link(&source_uri);
        let final_name = if !file_name.trim().is_empty() {
            file_name
        } else if let Some(n) = parsed_name {
            n
        } else if !source_uri.starts_with("magnet:?") {
            PathBuf::from(strip_file_scheme(&source_uri))
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("Torrent_{}", &info_hash[..8.min(info_hash.len())]))
        } else {
            format!("Torrent_{}", &info_hash[..8.min(info_hash.len())])
        };

        let mut initial_peers = parse_magnet_peers(&source_uri);
        for peer in extra_peers {
            if !initial_peers.contains(&peer) {
                initial_peers.push(peer);
            }
        }

        Self {
            id,
            magnet_uri: source_uri,
            info_hash,
            file_name: final_name,
            save_path,
            queue_name: Arc::new(RwLock::new(queue_name)),
            only_files: Arc::new(RwLock::new(only_files)),
            initial_peers,
            total_size: Arc::new(RwLock::new(None)),
            downloaded: Arc::new(RwLock::new(0)),
            peers_count: Arc::new(RwLock::new(0)),
            pieces_total: Arc::new(RwLock::new(0)),
            pieces_completed: Arc::new(RwLock::new(0)),
            state: Arc::new(RwLock::new(JobState::Queued)),
            status_text: Arc::new(RwLock::new("Initializing torrent...".to_string())),
            is_paused: Arc::new(AtomicBool::new(false)),
            deferred: Arc::new(AtomicBool::new(false)),
            manual_pause: Arc::new(AtomicBool::new(false)),
            job_speed_limit: Arc::new(AtomicU64::new(0)),
            run_id: Arc::new(AtomicU64::new(0)),
            cancel_notify: Arc::new(Notify::new()),
            engine,
            handle: Arc::new(RwLock::new(None)),
        }
    }

    pub async fn state(&self) -> JobState {
        *self.state.read().await
    }

    pub fn is_manually_paused(&self) -> bool {
        self.manual_pause.load(Ordering::SeqCst)
    }

    pub fn set_manual_pause(&self, val: bool) {
        self.manual_pause.store(val, Ordering::SeqCst);
    }

    pub fn is_deferred(&self) -> bool {
        self.deferred.load(Ordering::SeqCst)
    }

    pub fn set_deferred(&self, val: bool) {
        self.deferred.store(val, Ordering::SeqCst);
    }

    pub fn set_speed_limit(&self, bps: u64) {
        self.job_speed_limit.store(bps, Ordering::SeqCst);
        let engine = self.engine.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                engine.apply_effective_download_limit(bps).await;
            });
        }
    }

    pub async fn update_selected_files(&self, files: Vec<usize>) -> Result<(), String> {
        *self.only_files.write().await = Some(files.clone());
        let handle_opt = self.handle.read().await.clone();
        if let Some(handle) = handle_opt {
            let sess = self
                .engine
                .get_or_init_session(PathBuf::from(&self.save_path))
                .await?;
            let set: HashSet<usize> = files.into_iter().collect();
            sess.update_only_files(&handle, &set)
                .await
                .map_err(|e| format!("Failed updating selected torrent files: {e:#}"))?;
        }
        Ok(())
    }

    pub async fn boot(&mut self) {
        let _ = self.boot_for_manager().await;
    }

    /// Runs the real BitTorrent transfer until completion, pause, cancel, or fatal error.
    /// Returns `true` strictly when all selected pieces have been downloaded and SHA-1 verified.
    pub async fn boot_for_manager(&mut self) -> bool {
        let my_run = self.run_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.is_paused.store(false, Ordering::SeqCst);
        *self.state.write().await = JobState::Downloading;
        *self.status_text.write().await = "Waiting for peers (0 peers)".to_string();

        match self.execute_torrent(my_run).await {
            Ok(true) => true,
            Ok(false) => false,
            Err(err) => {
                if !self.is_cancelled_or_paused(my_run) {
                    *self.peers_count.write().await = 0;
                    *self.state.write().await = JobState::Failed;
                    *self.status_text.write().await = format!("Failed: {err}");
                    self.is_paused.store(true, Ordering::SeqCst);
                }
                false
            }
        }
    }

    async fn execute_torrent(&mut self, my_run: u64) -> Result<bool, String> {
        let out_dir = PathBuf::from(&self.save_path);
        tokio::fs::create_dir_all(&out_dir)
            .await
            .map_err(|e| format!("Could not create save directory: {e}"))?;

        let sess = self.engine.get_or_init_session(out_dir.clone()).await?;
        let job_bps = self.job_speed_limit.load(Ordering::SeqCst);
        self.engine.apply_effective_download_limit(job_bps).await;

        let existing_handle = self.handle.read().await.clone();
        let handle = match existing_handle {
            Some(existing) => {
                if let Err(e) = sess.unpause(&existing).await {
                    let msg = format!("{e:#}");
                    if !msg.contains("already live") {
                        return Err(format!("Failed resuming torrent: {msg}"));
                    }
                }
                existing
            }
            None => {
                let add_input = build_add_torrent_input(&self.magnet_uri)?;
                let selected = self.only_files.read().await.clone();
                let global_bps = self.engine.global_download_bps.load(Ordering::SeqCst);
                let effective_bps = combine_limits(global_bps, job_bps);
                let opts = AddTorrentOptions {
                    paused: false,
                    only_files: selected,
                    // Overwrite must be enabled so librqbit rechecks existing verified pieces on restart.
                    overwrite: true,
                    output_folder: Some(self.save_path.clone()),
                    initial_peers: if self.initial_peers.is_empty() {
                        None
                    } else {
                        Some(self.initial_peers.clone())
                    },
                    ratelimits: LimitsConfig {
                        download_bps: to_nonzero_u32(effective_bps),
                        upload_bps: None,
                    },
                    ..Default::default()
                };

                let add_fut = sess.add_torrent(add_input, Some(opts));
                let add_res = tokio::select! {
                    res = add_fut => res,
                    _ = self.cancel_notify.notified() => {
                        return Ok(false);
                    }
                };

                match add_res {
                    Ok(AddTorrentResponse::Added(_, h)) => {
                        *self.handle.write().await = Some(h.clone());
                        h
                    }
                    Ok(AddTorrentResponse::AlreadyManaged(_, h)) => {
                        if let Some(files) = self.only_files.read().await.clone() {
                            let set: HashSet<usize> = files.into_iter().collect();
                            let _ = sess.update_only_files(&h, &set).await;
                        }
                        let _ = sess.unpause(&h).await;
                        *self.handle.write().await = Some(h.clone());
                        h
                    }
                    Ok(AddTorrentResponse::ListOnly(_)) => {
                        return Err("Unexpected list-only response while starting torrent".to_string());
                    }
                    Err(e) => {
                        let err_str = format!("{e:#}");
                        if err_str.contains("address stream exhausted")
                            || err_str.contains("no way to discover torrent metainfo")
                            || err_str.contains("no known way to resolve peers")
                        {
                            // Zero peers available for magnet metadata: report 0 peers honestly until paused/canceled.
                            *self.peers_count.write().await = 0;
                            *self.downloaded.write().await = 0;
                            *self.status_text.write().await = "Waiting for peers (0 peers)".to_string();
                            while !self.is_cancelled_or_paused(my_run) {
                                tokio::select! {
                                    _ = self.cancel_notify.notified() => break,
                                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                                }
                            }
                            return Ok(false);
                        }
                        return Err(format!("Torrent start failed: {err_str}"));
                    }
                }
            }
        };

        if self.is_cancelled_or_paused(my_run) {
            let _ = sess.pause(&handle).await;
            return Ok(false);
        }

        if let Some(resolved_name) = handle.name() {
            if self.file_name.starts_with("Torrent_") || self.file_name.is_empty() {
                self.file_name = resolved_name;
            }
        }
        let hash_hex = handle.info_hash().as_string();
        if !hash_hex.is_empty() {
            self.info_hash = hash_hex;
        }
        let _ = handle.with_metadata(|m| {
            let pieces = m.lengths().total_pieces() as usize;
            if let Ok(mut guard) = self.pieces_total.try_write() {
                *guard = pieces;
            }
        });

        // Monitor live transfer statistics until completion, pause, cancel, or fatal error.
        loop {
            if self.is_cancelled_or_paused(my_run) {
                return Ok(false);
            }

            let stats = handle.stats();
            if stats.total_bytes > 0 {
                *self.total_size.write().await = Some(stats.total_bytes);
            }
            *self.downloaded.write().await = stats.progress_bytes;

            let live_peers = stats
                .live
                .as_ref()
                .map(|l| l.snapshot.peer_stats.live as usize)
                .unwrap_or(0);
            *self.peers_count.write().await = live_peers;

            let total_pieces = *self.pieces_total.read().await;
            if total_pieces > 0 && stats.total_bytes > 0 {
                let done_pieces = ((stats.progress_bytes as u128 * total_pieces as u128)
                    / stats.total_bytes as u128) as usize;
                *self.pieces_completed.write().await = done_pieces.min(total_pieces);
            }

            if stats.finished && stats.total_bytes > 0 {
                // Stop active upload/seeding automatically upon completion per FEAT-008 policy.
                let _ = sess.pause(&handle).await;
                *self.downloaded.write().await = stats.total_bytes;
                *self.pieces_completed.write().await = *self.pieces_total.read().await;
                *self.peers_count.write().await = 0;
                *self.state.write().await = JobState::Completed;
                return Ok(true);
            }

            match stats.state {
                TorrentStatsState::Initializing { .. } => {
                    *self.status_text.write().await = "Checking torrent pieces...".to_string();
                }
                TorrentStatsState::Live => {
                    *self.status_text.write().await = if live_peers == 0 {
                        "Waiting for peers (0 peers)".to_string()
                    } else {
                        format!("Downloading ({live_peers} peers)")
                    };
                }
                TorrentStatsState::Paused => {
                    if !self.is_cancelled_or_paused(my_run) {
                        *self.status_text.write().await = "Paused".to_string();
                        return Ok(false);
                    }
                }
                TorrentStatsState::Error => {
                    let msg = stats
                        .error
                        .unwrap_or_else(|| "Unknown BitTorrent error".to_string());
                    return Err(msg);
                }
            }

            tokio::select! {
                _ = self.cancel_notify.notified() => {
                    return Ok(false);
                }
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        }
    }

    fn is_cancelled_or_paused(&self, my_run: u64) -> bool {
        self.is_paused.load(Ordering::SeqCst) || self.run_id.load(Ordering::SeqCst) != my_run
    }

    pub async fn get_status(&self) -> JobStatus {
        let downloaded = *self.downloaded.read().await;
        let total_size = *self.total_size.read().await;
        let status = self.status_text.read().await.clone();
        let pieces_tot = *self.pieces_total.read().await;
        let pieces_comp = *self.pieces_completed.read().await;

        let chunks = if pieces_tot > 0 {
            vec![ChunkStatus {
                start: 0,
                end: pieces_tot as u64,
                downloaded: pieces_comp as u64,
            }]
        } else {
            Vec::new()
        };

        JobStatus {
            id: self.id,
            url: self.magnet_uri.clone(),
            file_name: self.file_name.clone(),
            save_path: self.save_path.clone(),
            queue: self.queue_name.read().await.clone(),
            total_size,
            downloaded,
            status_text: status,
            chunks,
        }
    }

    pub async fn pause(&mut self) {
        if self.state().await.is_terminal() {
            return;
        }
        self.run_id.fetch_add(1, Ordering::SeqCst);
        self.is_paused.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();

        if let Some(handle) = self.handle.read().await.clone() {
            if let Ok(sess) = self.engine.get_or_init_session(PathBuf::from(&self.save_path)).await {
                let _ = sess.pause(&handle).await;
            }
        }

        *self.peers_count.write().await = 0;
        *self.state.write().await = JobState::Paused;
        *self.status_text.write().await = "Paused".to_string();
    }

    pub async fn resume(&mut self) {
        if self.state().await.is_terminal() {
            return;
        }
        let _ = self.boot_for_manager().await;
    }

    pub async fn cancel(&mut self) {
        if self.state().await == JobState::Completed {
            return;
        }
        self.run_id.fetch_add(1, Ordering::SeqCst);
        self.is_paused.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();

        self.remove_from_session(false).await;
        *self.peers_count.write().await = 0;
        *self.state.write().await = JobState::Canceled;
        *self.status_text.write().await = "Cancelled".to_string();
    }

    pub async fn remove_from_session(&self, delete_files: bool) {
        let handle_opt = self.handle.write().await.take();
        if let Some(handle) = handle_opt {
            if let Ok(sess) = self.engine.get_or_init_session(PathBuf::from(&self.save_path)).await {
                let _ = sess.delete(handle.id().into(), delete_files).await;
            }
        }
    }
}

fn to_nonzero_u32(bps: u64) -> Option<NonZeroU32> {
    if bps == 0 {
        None
    } else {
        NonZeroU32::new(bps.min(u32::MAX as u64) as u32)
    }
}

fn combine_limits(global_bps: u64, job_bps: u64) -> u64 {
    match (global_bps, job_bps) {
        (0, 0) => 0,
        (g, 0) => g,
        (0, j) => j,
        (g, j) => g.min(j),
    }
}

fn strip_file_scheme(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("file:///") {
        urlencoding::decode(rest)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| rest.to_string())
    } else if let Some(rest) = uri.strip_prefix("file://") {
        urlencoding::decode(rest)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| rest.to_string())
    } else {
        uri.to_string()
    }
}

fn build_add_torrent_input(source_uri: &str) -> Result<AddTorrent<'static>, String> {
    let trimmed = source_uri.trim();
    if trimmed.starts_with("magnet:?")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return Ok(AddTorrent::from_url(trimmed.to_string()));
    }
    let local_path = strip_file_scheme(trimmed);
    let bytes = std::fs::read(&local_path)
        .map_err(|e| format!("Failed reading local .torrent file '{local_path}': {e}"))?;
    Ok(AddTorrent::from_bytes(bytes))
}

/// Parses BEP 9 peer hints (`&x.pe=ip:port`) from a magnet URI.
pub fn parse_magnet_peers(uri: &str) -> Vec<SocketAddr> {
    let mut peers = Vec::new();
    if let Some(query) = uri.strip_prefix("magnet:?") {
        for param in query.split('&') {
            if let Some(raw_peer) = param.strip_prefix("x.pe=") {
                let decoded = urlencoding::decode(raw_peer)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw_peer.to_string());
                if let Ok(addr) = decoded.parse::<SocketAddr>() {
                    if !peers.contains(&addr) {
                        peers.push(addr);
                    }
                }
            }
        }
    }
    peers
}

/// Parses a magnet URI into (info_hash, optional_display_name).
pub fn parse_magnet_link(uri: &str) -> (String, Option<String>) {
    let mut info_hash = String::new();
    let mut display_name = None;

    if let Some(query) = uri.strip_prefix("magnet:?") {
        for param in query.split('&') {
            if let Some(xt) = param.strip_prefix("xt=urn:btih:") {
                info_hash = xt.to_string();
            } else if let Some(dn) = param.strip_prefix("dn=") {
                if let Ok(decoded) = urlencoding::decode(dn) {
                    display_name = Some(decoded.to_string());
                }
            }
        }
    }

    if info_hash.is_empty() {
        info_hash = "unknown".to_string();
    }

    (info_hash, display_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use librqbit::spawn_utils::BlockingSpawner;
    use librqbit::{create_torrent, CreateTorrentOptions};
    use std::net::Ipv4Addr;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "foxloader-bt-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_pattern_bytes(seed: u8, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| seed.wrapping_add((i.wrapping_mul(31) ^ (i >> 5)) as u8))
            .collect()
    }

    async fn spawn_local_seeder(
        torrent_bytes: Vec<u8>,
        source_dir: PathBuf,
    ) -> (Arc<Session>, SocketAddr) {
        let sess = Session::new_with_opts(
            source_dir.clone(),
            SessionOptions {
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                listen: Some(ListenerOptions {
                    mode: ListenerMode::TcpOnly,
                    listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect("seeder session start");

        let handle = sess
            .add_torrent(
                AddTorrent::from_bytes(torrent_bytes),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(source_dir.to_string_lossy().to_string()),
                    ..Default::default()
                }),
            )
            .await
            .expect("seeder add_torrent")
            .into_handle()
            .expect("seeder handle");

        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let st = handle.stats();
                if matches!(st.state, TorrentStatsState::Live) && st.finished {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("seeder became live");

        let addr = sess.listen_addr().expect("seeder listen_addr");
        (sess, addr)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn torrent_multi_file_two_local_peers_selective_files_and_byte_match() {
        let root = unique_temp_dir("two-peers");
        let src_dir = root.join("src_bundle");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let alpha = make_pattern_bytes(0x11, 96 * 1024 + 137);
        let beta = make_pattern_bytes(0x55, 84 * 1024 + 59);
        let gamma = make_pattern_bytes(0x99, 104 * 1024 + 211);
        std::fs::write(src_dir.join("alpha.bin"), &alpha).unwrap();
        std::fs::write(src_dir.join("beta.bin"), &beta).unwrap();
        std::fs::write(src_dir.join("gamma.bin"), &gamma).unwrap();

        let created = create_torrent(
            &src_dir,
            CreateTorrentOptions {
                piece_length: Some(32 * 1024),
                ..Default::default()
            },
            &BlockingSpawner::new(1),
        )
        .await
        .expect("create_torrent");
        let torrent_bytes = created.as_bytes().expect("torrent bytes").to_vec();
        let torrent_file_path = root.join("bundle.torrent");
        std::fs::write(&torrent_file_path, &torrent_bytes).unwrap();

        let (_seeder1, addr1) = spawn_local_seeder(torrent_bytes.clone(), src_dir.clone()).await;
        let (_seeder2, addr2) = spawn_local_seeder(torrent_bytes.clone(), src_dir.clone()).await;

        let engine = Arc::new(TorrentEngine::new(true));

        // 1. Inspect metadata file list before selective download.
        let inspected = engine
            .inspect_torrent(torrent_file_path.to_str().unwrap(), &[])
            .await
            .expect("inspect_torrent");
        assert_eq!(inspected.files.len(), 3);
        let idx_alpha = inspected.files.iter().find(|f| f.name.ends_with("alpha.bin")).unwrap().index;
        let idx_gamma = inspected.files.iter().find(|f| f.name.ends_with("gamma.bin")).unwrap().index;

        // 2. Magnet URI carrying both local peer hints (BEP 9 x.pe) + selective file indices.
        let magnet = format!(
            "magnet:?xt=urn:btih:{}&dn=Bundle&x.pe={}&x.pe={}",
            created.info_hash().as_string(),
            addr1,
            addr2
        );
        let mut job = TorrentDownloadJob::new(
            101,
            magnet,
            String::new(),
            dst_dir.to_string_lossy().to_string(),
            "main".to_string(),
            Some(vec![idx_alpha, idx_gamma]),
            Vec::new(),
            engine.clone(),
        );

        let completed = tokio::time::timeout(Duration::from_secs(30), job.boot_for_manager())
            .await
            .expect("two-peer torrent timed out");
        assert!(completed, "torrent did not complete: {}", job.get_status().await.status_text);
        assert_eq!(job.state().await, JobState::Completed);

        let downloaded_alpha = std::fs::read(dst_dir.join("alpha.bin")).expect("alpha.bin missing");
        let downloaded_gamma = std::fs::read(dst_dir.join("gamma.bin")).expect("gamma.bin missing");
        assert_eq!(downloaded_alpha, alpha, "alpha.bin byte mismatch");
        assert_eq!(downloaded_gamma, gamma, "gamma.bin byte mismatch");

        job.remove_from_session(false).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn torrent_zero_peers_shows_zero_progress_and_cancels_cleanly() {
        let root = unique_temp_dir("zero-peers");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(src_dir.join("lone.bin"), make_pattern_bytes(0x33, 65536)).unwrap();

        let created = create_torrent(
            &src_dir,
            CreateTorrentOptions {
                piece_length: Some(16384),
                ..Default::default()
            },
            &BlockingSpawner::new(1),
        )
        .await
        .unwrap();
        let torrent_path = root.join("lone.torrent");
        std::fs::write(&torrent_path, created.as_bytes().unwrap()).unwrap();

        let engine = Arc::new(TorrentEngine::new(true));
        let mut job = TorrentDownloadJob::new(
            102,
            torrent_path.to_string_lossy().to_string(),
            "lone.bin".to_string(),
            dst_dir.to_string_lossy().to_string(),
            "main".to_string(),
            None,
            Vec::new(),
            engine.clone(),
        );

        let mut runner = job.clone();
        let handle = tokio::spawn(async move { runner.boot_for_manager().await });

        tokio::time::sleep(Duration::from_millis(600)).await;
        let st = job.get_status().await;
        assert_eq!(*job.peers_count.read().await, 0, "must report 0 real peers");
        assert_eq!(st.downloaded, 0, "must never fabricate progress with 0 peers");
        assert!(
            st.status_text.contains("0 peers") || st.status_text.contains("Checking"),
            "unexpected zero-peer status: {}",
            st.status_text
        );

        job.cancel().await;
        let finished_ok = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("worker did not exit after cancel")
            .expect("worker panicked");
        assert!(!finished_ok);
        assert_eq!(job.state().await, JobState::Canceled);
        assert!(job.handle.read().await.is_none(), "session handle must be released");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn torrent_pause_restart_resume_and_speed_limit() {
        let root = unique_temp_dir("restart-resume");
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let payload = make_pattern_bytes(0x77, 512 * 1024);
        std::fs::write(src_dir.join("resume_me.bin"), &payload).unwrap();

        let created = create_torrent(
            &src_dir,
            CreateTorrentOptions {
                piece_length: Some(32 * 1024),
                ..Default::default()
            },
            &BlockingSpawner::new(1),
        )
        .await
        .unwrap();
        let torrent_bytes = created.as_bytes().unwrap().to_vec();
        let torrent_path = root.join("resume.torrent");
        std::fs::write(&torrent_path, &torrent_bytes).unwrap();

        let (_seeder, addr) = spawn_local_seeder(torrent_bytes, src_dir.clone()).await;

        // Phase 1: start with a 128 KiB/s cap, then pause mid-transfer and drop the engine (simulated restart).
        {
            let engine1 = Arc::new(TorrentEngine::new(true));
            let mut job1 = TorrentDownloadJob::new(
                103,
                torrent_path.to_string_lossy().to_string(),
                "resume_me.bin".to_string(),
                dst_dir.to_string_lossy().to_string(),
                "main".to_string(),
                None,
                vec![addr],
                engine1,
            );
            job1.set_speed_limit(128 * 1024);

            let mut runner = job1.clone();
            let task = tokio::spawn(async move { runner.boot_for_manager().await });
            tokio::time::sleep(Duration::from_millis(500)).await;
            job1.pause().await;
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
            job1.remove_from_session(false).await;
        }

        // Phase 2: fresh engine after restart re-verifies any existing pieces and finishes byte-perfect.
        let engine2 = Arc::new(TorrentEngine::new(true));
        let mut job2 = TorrentDownloadJob::new(
            103,
            torrent_path.to_string_lossy().to_string(),
            "resume_me.bin".to_string(),
            dst_dir.to_string_lossy().to_string(),
            "main".to_string(),
            None,
            vec![addr],
            engine2,
        );
        let done = tokio::time::timeout(Duration::from_secs(30), job2.boot_for_manager())
            .await
            .expect("resumed torrent timed out");
        assert!(done, "resumed torrent failed: {}", job2.get_status().await.status_text);
        assert_eq!(job2.state().await, JobState::Completed);
        assert_eq!(std::fs::read(dst_dir.join("resume_me.bin")).unwrap(), payload);

        job2.remove_from_session(false).await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
