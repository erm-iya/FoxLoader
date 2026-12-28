pub mod http;
pub mod media;
pub mod torrent;
use self::http::HttpDownloadJob;
use self::media::MediaStreamJob;
use self::torrent::TorrentDownloadJob;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Starting,
    Downloading,
    Paused,
    Completed,
    Failed,
    Canceled,
}

impl JobState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Canceled)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ResumeMode {
    #[default]
    Unknown,
    Restart,
    Ranged,
}

#[derive(Serialize)]
pub struct ChunkStatus {
    pub start: u64,
    pub end: u64,
    pub downloaded: u64,
}

#[derive(Serialize)]
pub struct JobStatus {
    pub id: u64,
    pub url: String,
    pub file_name: String,
    pub save_path: String,
    pub queue: String,
    pub total_size: Option<u64>,
    pub downloaded: u64,
    pub status_text: String,
    pub chunks: Vec<ChunkStatus>,
}

#[derive(Clone)]
pub enum DownloadJob {
    Http(HttpDownloadJob),
    Media(MediaStreamJob),
    Torrent(TorrentDownloadJob),
}

impl DownloadJob {
    pub async fn boot(&mut self) {
        match self {
            Self::Http(job) => job.boot().await,
            Self::Media(job) => {
                let _ = job.boot_for_manager().await;
            }
            Self::Torrent(job) => job.boot().await,
        }
    }

    pub async fn get_status(&self) -> JobStatus {
        match self {
            Self::Http(job) => job.get_status().await,
            Self::Media(job) => job.get_status().await,
            Self::Torrent(job) => job.get_status().await,
        }
    }

    pub async fn state(&self) -> JobState {
        match self {
            Self::Http(job) => job.state().await,
            Self::Media(job) => job.state().await,
            Self::Torrent(job) => job.state().await,
        }
    }

    pub async fn is_completed(&self) -> bool {
        self.state().await == JobState::Completed
    }

    pub fn is_manually_paused(&self) -> bool {
        match self {
            Self::Http(job) => job.is_manually_paused(),
            Self::Media(job) => job.is_manually_paused(),
            Self::Torrent(job) => job.is_manually_paused(),
        }
    }

    pub fn set_manual_pause(&self, val: bool) {
        match self {
            Self::Http(job) => job.set_manual_pause(val),
            Self::Media(job) => job.set_manual_pause(val),
            Self::Torrent(job) => job.set_manual_pause(val),
        }
    }

    pub fn is_deferred(&self) -> bool {
        match self {
            Self::Http(job) => job.is_deferred(),
            Self::Media(job) => job.is_deferred(),
            Self::Torrent(job) => job.is_deferred(),
        }
    }

    pub fn set_deferred(&self, val: bool) {
        match self {
            Self::Http(job) => job.set_deferred(val),
            Self::Media(job) => job.set_deferred(val),
            Self::Torrent(job) => job.set_deferred(val),
        }
    }

    pub fn set_speed_limit(&self, bps: u64) {
        match self {
            Self::Http(job) => job.set_speed_limit(bps),
            Self::Media(job) => job.set_speed_limit(bps),
            Self::Torrent(job) => job.set_speed_limit(bps),
        }
    }

    pub async fn pause(&mut self) {
        match self {
            Self::Http(job) => job.pause().await,
            Self::Media(job) => job.pause().await,
            Self::Torrent(job) => job.pause().await,
        }
    }

    pub async fn resume(&mut self) {
        match self {
            Self::Http(job) => job.resume().await,
            Self::Media(job) => {
                let _ = job.boot_for_manager().await;
            }
            Self::Torrent(job) => job.resume().await,
        }
    }

    pub async fn cancel(&mut self) {
        match self {
            Self::Http(job) => job.cancel().await,
            Self::Media(job) => job.cancel().await,
            Self::Torrent(job) => job.cancel().await,
        }
    }

    pub async fn set_queue(&mut self, new_queue: String) {
        match self {
            Self::Http(job) => *job.queue_name.write().await = new_queue,
            Self::Media(job) => *job.queue_name.write().await = new_queue,
            Self::Torrent(job) => *job.queue_name.write().await = new_queue,
        }
    }
}
