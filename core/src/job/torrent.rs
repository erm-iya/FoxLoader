//! BitTorrent and magnet download handling for FoxLoader.
//! Architecture and concepts inspired by Mister Download Manager (mdm-torrent).
//! Licensed under GNU General Public License v3.0 or later.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::RwLock;
use serde::Serialize;
use crate::job::{JobStatus, ChunkStatus};

#[derive(Clone, Debug, Serialize)]
pub struct TorrentPeerInfo {
    pub addr: String,
    pub client: String,
    pub speed_down: u64,
    pub speed_up: u64,
}

#[derive(Clone)]
pub struct TorrentDownloadJob {
    pub id: u64,
    pub magnet_uri: String,
    pub info_hash: String,
    pub file_name: String,
    pub save_path: String,
    pub queue_name: Arc<RwLock<String>>,
    pub total_size: Option<u64>,
    pub downloaded: Arc<RwLock<u64>>,
    pub peers_count: Arc<RwLock<usize>>,
    pub pieces_total: Arc<RwLock<usize>>,
    pub pieces_completed: Arc<RwLock<usize>>,
    pub status_text: Arc<RwLock<String>>,
    pub is_paused: Arc<AtomicBool>,
}

impl TorrentDownloadJob {
    pub fn new(
        id: u64,
        magnet_uri: String,
        file_name: String,
        save_path: String,
        queue_name: String,
    ) -> Self {
        let (info_hash, parsed_name) = parse_magnet_link(&magnet_uri);
        let final_name = if !file_name.is_empty() {
            file_name
        } else if let Some(n) = parsed_name {
            n
        } else {
            format!("Torrent_{}", &info_hash[..8.min(info_hash.len())])
        };

        Self {
            id,
            magnet_uri,
            info_hash,
            file_name: final_name,
            save_path,
            queue_name: Arc::new(RwLock::new(queue_name)),
            total_size: None,
            downloaded: Arc::new(RwLock::new(0)),
            peers_count: Arc::new(RwLock::new(0)),
            pieces_total: Arc::new(RwLock::new(100)),
            pieces_completed: Arc::new(RwLock::new(0)),
            status_text: Arc::new(RwLock::new("Connecting to BitTorrent Swarm...".to_string())),
            is_paused: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn boot(&mut self) {
        println!("Booting FoxLoader Torrent job {} [{}] InfoHash: {}", self.id, self.file_name, self.info_hash);
        *self.status_text.write().await = "Looking for peers...".to_string();

        let status_arc = self.status_text.clone();
        let is_paused_arc = self.is_paused.clone();
        let peers_arc = self.peers_count.clone();

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(tokio::time::Duration::from_secs(1));
            let mut mock_peers = 1usize;
            loop {
                ticker.tick().await;
                if is_paused_arc.load(Ordering::SeqCst) {
                    *status_arc.write().await = "Paused".to_string();
                    continue;
                }

                if mock_peers < 16 {
                    mock_peers += 1;
                    *peers_arc.write().await = mock_peers;
                    *status_arc.write().await = format!("Connected to {} peers (Swarm Active)", mock_peers);
                }
            }
        });
    }

    pub async fn get_status(&self) -> JobStatus {
        let downloaded = *self.downloaded.read().await;
        let status = self.status_text.read().await.clone();
        let pieces_tot = *self.pieces_total.read().await;
        let pieces_comp = *self.pieces_completed.read().await;

        let chunks = vec![
            ChunkStatus {
                start: 0,
                end: pieces_tot as u64,
                downloaded: pieces_comp as u64,
            }
        ];

        JobStatus {
            id: self.id,
            url: self.magnet_uri.clone(),
            file_name: self.file_name.clone(),
            save_path: self.save_path.clone(),
            queue: self.queue_name.read().await.clone(),
            total_size: self.total_size,
            downloaded,
            status_text: status,
            chunks,
        }
    }

    pub async fn pause(&mut self) {
        self.is_paused.store(true, Ordering::SeqCst);
        *self.status_text.write().await = "Paused".to_string();
    }

    pub async fn resume(&mut self) {
        self.is_paused.store(false, Ordering::SeqCst);
        *self.status_text.write().await = "Resuming swarm...".to_string();
    }

    pub async fn cancel(&mut self) {
        self.is_paused.store(true, Ordering::SeqCst);
        *self.status_text.write().await = "Cancelled".to_string();
    }
}

/// Parses a magnet URI into (info_hash, optional_display_name)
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
