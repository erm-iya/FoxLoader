use crate::bandwidth::BandwidthLimiter;
use crate::job::http::{HttpDownloadJob, RangedPart};
use crate::job::media::{is_segmented_stream_url, MediaStreamJob};
use crate::job::torrent::{TorrentDownloadJob, TorrentEngine};
use crate::job::{DownloadJob, JobState, JobStatus, ResumeMode};
use crate::queue::{QueueEngine, SchedulerAction};
use crate::settings::SettingsManager;
use crate::storage::{
    atomic_write_file, normalized_destination_key, reserve_unique_filename, TransactionalFileSaver,
};
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::RwLock;

pub const DB_SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone)]
pub struct DatabaseFile {
    pub schema_version: u32,
    pub revision: u64,
    pub next_id: u64,
    pub items: Vec<DbItem>,
    #[serde(default)]
    pub queue_orders: HashMap<String, Vec<u64>>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct DbItem {
    pub id: u64,
    pub url: String,
    pub file_name: String,
    pub save_path: String,
    pub queue: String,
    #[serde(default)]
    pub status_text: String,
    #[serde(default)]
    pub total_size: Option<u64>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub resume_mode: ResumeMode,
    #[serde(default)]
    pub parts: Vec<RangedPart>,
    #[serde(default)]
    pub manual_pause: bool,
    #[serde(default)]
    pub user_specified_name: bool,
    #[serde(default)]
    pub only_files: Option<Vec<usize>>,
    #[serde(default)]
    pub torrent_mode: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InteractiveReq {
    pub url: String,
    pub file_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BatchInteractiveLink {
    pub url: String,
    pub file_name: String,
    pub file_type: String,
    pub link_text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BatchInteractiveReq {
    pub page_url: String,
    pub links: Vec<BatchInteractiveLink>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ChecksumReq {
    pub file_path: String,
    pub algorithm: String, // "md5" or "sha256"
    #[serde(default)]
    pub expected_hash: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ChecksumRes {
    pub file_path: String,
    pub hash: String,
    pub matches: Option<bool>,
}

#[derive(Clone)]
pub struct DownloadManager {
    last_id: Arc<RwLock<u64>>,
    db_revision: Arc<RwLock<u64>>,
    db_load_error: Arc<RwLock<Option<String>>>,
    db_write_lock: Arc<tokio::sync::Mutex<()>>,
    jobs: Arc<RwLock<HashMap<u64, Arc<RwLock<DownloadJob>>>>>,
    interactive_queue: Arc<RwLock<Vec<InteractiveReq>>>,
    batch_interactive_queue: Arc<RwLock<Vec<BatchInteractiveReq>>>,
    pub settings_manager: Arc<SettingsManager>,
    pub queue_engine: Arc<QueueEngine>,
    pub bandwidth_limiter: BandwidthLimiter,
    pub torrent_engine: Arc<TorrentEngine>,
}

impl DownloadManager {
    pub fn new() -> Self {
        let settings_mgr = Arc::new(SettingsManager::new("settings.json"));
        let initial_settings = settings_mgr.settings.try_read().map(|s| s.clone()).unwrap_or_default();
        let queue_eng = Arc::new(QueueEngine::new(settings_mgr.clone()));
        let bandwidth_limiter = BandwidthLimiter::new(
            &initial_settings.speed_limiter,
            &initial_settings.per_host_settings,
        );
        let torrent_engine = Arc::new(TorrentEngine::from_env());

        Self {
            last_id: Arc::new(RwLock::new(0)),
            db_revision: Arc::new(RwLock::new(0)),
            db_load_error: Arc::new(RwLock::new(None)),
            db_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            jobs: Arc::new(RwLock::new(HashMap::new())),
            interactive_queue: Arc::new(RwLock::new(Vec::new())),
            batch_interactive_queue: Arc::new(RwLock::new(Vec::new())),
            settings_manager: settings_mgr,
            queue_engine: queue_eng,
            bandwidth_limiter,
            torrent_engine,
        }
    }

    pub async fn db_error(&self) -> Option<String> {
        self.db_load_error.read().await.clone()
    }

    pub fn start_background_workers(&self) {
        let mgr = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                mgr.process_queues().await;
            }
        });

        let mgr_sched = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(10)).await;
                let actions = mgr_sched.queue_engine.evaluate_scheduler().await;
                for action in actions {
                    match action {
                        SchedulerAction::StartQueue(qid) => {
                            let _ = mgr_sched.start_queue(&qid).await;
                        }
                        SchedulerAction::StopQueue(qid) => {
                            let _ = mgr_sched.stop_queue(&qid).await;
                        }
                    }
                }
            }
        });
    }

    /// Resolves a queue identifier or display name against configured queues.
    /// Empty string represents a queueless item; unknown non-empty names return Err (Q07).
    pub async fn resolve_existing_queue(&self, input: &str) -> Result<String, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let settings = self.settings_manager.get().await;
        for q in &settings.queues {
            if q.id.eq_ignore_ascii_case(trimmed) || q.name.eq_ignore_ascii_case(trimmed) {
                return Ok(q.id.clone());
            }
        }
        Err(format!("Unknown queue '{trimmed}'"))
    }

    pub async fn normalize_queue_id(&self, input: &str) -> String {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let settings = self.settings_manager.get().await;
        for q in &settings.queues {
            if q.id.eq_ignore_ascii_case(trimmed) || q.name.eq_ignore_ascii_case(trimmed) {
                return q.id.clone();
            }
        }
        trimmed.to_string()
    }

    async fn count_running_in_queue(&self, queue_id: &str) -> usize {
        if queue_id.is_empty() {
            return 0;
        }
        let item_ids = self.queue_engine.get_queue_items(queue_id).await;
        let jobs_guard = self.jobs.read().await;
        let mut running = 0usize;
        for id in item_ids {
            if let Some(job_arc) = jobs_guard.get(&id) {
                let j = job_arc.read().await;
                if matches!(j.state().await, JobState::Starting | JobState::Downloading) {
                    running += 1;
                }
            }
        }
        running
    }

    async fn queue_max_concurrent(&self, queue_id: &str) -> u32 {
        if queue_id.is_empty() {
            return 0;
        }
        let settings = self.settings_manager.get().await;
        settings
            .queues
            .iter()
            .find(|q| q.id == queue_id)
            .map(|q| q.max_concurrent)
            .unwrap_or(0)
    }

    pub async fn process_queues(&self) {
        let settings = self.settings_manager.get().await;
        for q_cfg in &settings.queues {
            if !self.queue_engine.is_queue_running(&q_cfg.id).await {
                continue;
            }

            let item_ids = self.queue_engine.get_queue_items(&q_cfg.id).await;
            let mut running_count = 0usize;
            let mut pending_ids = Vec::new();
            let mut total_existing = 0usize;
            let mut total_completed = 0usize;

            let jobs_guard = self.jobs.read().await;
            for &id in &item_ids {
                if let Some(job_arc) = jobs_guard.get(&id) {
                    total_existing += 1;
                    let j = job_arc.read().await;
                    let state = j.state().await;

                    match state {
                        JobState::Completed => {
                            total_completed += 1;
                        }
                        JobState::Canceled | JobState::Failed => {
                            // Permanent failures and canceled jobs never occupy a slot or auto-restart (Q05).
                        }
                        JobState::Starting | JobState::Downloading => {
                            running_count += 1;
                        }
                        JobState::Paused => {
                            // Manually paused items are never auto-resumed by queue ticks (Q01).
                        }
                        JobState::Queued => {
                            if !j.is_deferred() && !j.is_manually_paused() {
                                pending_ids.push(id);
                            }
                        }
                    }
                }
            }
            drop(jobs_guard);

            if running_count > 0 {
                self.queue_engine.mark_queue_active_work(&q_cfg.id).await;
            }

            let slots = if q_cfg.max_concurrent == 0 {
                pending_ids.len()
            } else {
                (q_cfg.max_concurrent as usize).saturating_sub(running_count)
            };

            let mut dispatched = 0usize;
            for &p_id in pending_ids.iter().take(slots) {
                self.queue_engine.mark_queue_active_work(&q_cfg.id).await;
                self.start_queued_job(p_id).await;
                dispatched += 1;
            }

            // Fire finish action only when an active run genuinely drained to all-completed (Q03).
            if running_count == 0
                && dispatched == 0
                && pending_ids.is_empty()
                && total_existing > 0
                && total_completed == total_existing
            {
                self.queue_engine
                    .try_fire_finish_action(&q_cfg.id, q_cfg.stop_on_empty, &q_cfg.power_action_on_finish)
                    .await;
            }
        }
    }

    async fn start_queued_job(&self, id: u64) {
        let Some(job_arc) = self.jobs.read().await.get(&id).cloned() else {
            return;
        };

        let mut http_to_spawn: Option<(HttpDownloadJob, bool)> = None;
        let mut media_to_spawn: Option<MediaStreamJob> = None;
        let mut torrent_to_spawn: Option<TorrentDownloadJob> = None;
        {
            let mut job = job_arc.write().await;
            if job.state().await != JobState::Queued {
                return;
            }
            match &mut *job {
                DownloadJob::Http(h) => {
                    h.is_paused.store(false, Ordering::SeqCst);
                    h.set_deferred(false);
                    h.set_manual_pause(false);
                    *h.state.write().await = JobState::Starting;
                    *h.status_text.write().await = "Starting...".to_string();
                    let needs_probe = h.total_size.is_none() && h.parts.read().await.is_empty();
                    http_to_spawn = Some((h.clone(), needs_probe));
                }
                DownloadJob::Media(m) => {
                    m.is_paused.store(false, Ordering::SeqCst);
                    m.set_deferred(false);
                    m.set_manual_pause(false);
                    *m.state.write().await = JobState::Starting;
                    *m.status_text.write().await = "Starting stream...".to_string();
                    media_to_spawn = Some(m.clone());
                }
                DownloadJob::Torrent(t) => {
                    t.is_paused.store(false, Ordering::SeqCst);
                    t.set_deferred(false);
                    t.set_manual_pause(false);
                    *t.state.write().await = JobState::Starting;
                    *t.status_text.write().await = "Starting torrent...".to_string();
                    torrent_to_spawn = Some(t.clone());
                }
            }
        }

        if let Some((job_clone, needs_probe)) = http_to_spawn {
            self.spawn_http_transfer(job_arc, job_clone, needs_probe);
        } else if let Some(media_clone) = media_to_spawn {
            self.spawn_media_transfer(job_arc, media_clone);
        } else if let Some(torrent_clone) = torrent_to_spawn {
            self.spawn_torrent_transfer(job_arc, torrent_clone);
        }
    }

    fn spawn_torrent_transfer(
        &self,
        arc_job: Arc<RwLock<DownloadJob>>,
        mut job_clone: TorrentDownloadJob,
    ) {
        let manager = self.clone();
        tokio::spawn(async move {
            let speed = manager.settings_manager.get().await.speed_limiter;
            manager.torrent_engine.apply_global_speed_limit(&speed).await;
            let completed = job_clone.boot_for_manager().await;
            let status_arc = job_clone.status_text.clone();
            let mut writer = arc_job.write().await;
            *writer = DownloadJob::Torrent(job_clone);
            drop(writer);
            let _ = manager.save_db().await;
            if completed {
                *status_arc.write().await = "Completed".to_string();
            }
            manager.process_queues().await;
        });
    }

    fn spawn_media_transfer(
        &self,
        arc_job: Arc<RwLock<DownloadJob>>,
        mut job_clone: MediaStreamJob,
    ) {
        let manager = self.clone();
        tokio::spawn(async move {
            let completed = job_clone.boot_for_manager().await;
            let status_arc = job_clone.status_text.clone();
            let mut writer = arc_job.write().await;
            *writer = DownloadJob::Media(job_clone);
            drop(writer);
            let _ = manager.save_db().await;
            if completed {
                *status_arc.write().await = "Completed".to_string();
            }
            manager.process_queues().await;
        });
    }

    fn spawn_http_transfer(
        &self,
        arc_job: Arc<RwLock<DownloadJob>>,
        mut job_clone: HttpDownloadJob,
        needs_probe: bool,
    ) {
        let manager = self.clone();
        tokio::spawn(async move {
            if needs_probe {
                if let Err(e) = job_clone.fetch_info_and_validate().await {
                    *job_clone.state.write().await = JobState::Failed;
                    *job_clone.status_text.write().await = format!("Failed: {e}");
                    job_clone.is_paused.store(true, Ordering::SeqCst);
                    let mut writer = arc_job.write().await;
                    *writer = DownloadJob::Http(job_clone);
                    drop(writer);
                    let _ = manager.save_db().await;
                    manager.process_queues().await;
                    return;
                }
                let mut writer = arc_job.write().await;
                *writer = DownloadJob::Http(job_clone.clone());
                drop(writer);
                let _ = manager.save_db().await;
            }

            let completed = job_clone.boot_for_manager().await;
            let status_arc = job_clone.status_text.clone();
            let completed_save_path = job_clone.save_path.clone();
            let completed_file_name = job_clone.file_name.clone();
            let auto_extract_enabled = manager.settings_manager.get().await.engine.auto_extract;
            let mut writer = arc_job.write().await;
            *writer = DownloadJob::Http(job_clone);
            drop(writer);
            let _ = manager.save_db().await;

            // Only expose "Completed" after database.json has durably recorded the commit.
            if completed {
                *status_arc.write().await = "Completed".to_string();
                if auto_extract_enabled && crate::extract::is_archive(&completed_file_name) {
                    // Extraction runs after completion and never downgrades download status on error (R12).
                    let archive_path = Path::new(&completed_save_path).join(&completed_file_name);
                    let stem = archive_path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("extracted");
                    let target_dir = Path::new(&completed_save_path).join(stem);
                    tokio::spawn(async move {
                        let outcome = crate::extract::extract_archive_detailed(
                            &archive_path.to_string_lossy(),
                            Some(&target_dir.to_string_lossy()),
                            false,
                        )
                        .await;
                        if !outcome.success {
                            eprintln!("Auto-extract failed for {}: {}", archive_path.display(), outcome.message);
                        }
                    });
                }
            }
            manager.process_queues().await;
        });
    }

    pub async fn push_interactive(&self, req: InteractiveReq) {
        self.interactive_queue.write().await.push(req);
    }

    pub async fn pop_interactive(&self) -> Option<InteractiveReq> {
        let mut q = self.interactive_queue.write().await;
        if q.is_empty() {
            None
        } else {
            Some(q.remove(0))
        }
    }

    pub async fn push_batch_interactive(&self, req: BatchInteractiveReq) {
        self.batch_interactive_queue.write().await.push(req);
    }

    pub async fn pop_batch_interactive(&self) -> Option<BatchInteractiveReq> {
        let mut q = self.batch_interactive_queue.write().await;
        if q.is_empty() {
            None
        } else {
            Some(q.remove(0))
        }
    }

    pub async fn load_db(&self) {
        let settings = self.settings_manager.get().await;
        let db_path = crate::settings::resolve_config_path("database.json");
        if !db_path.exists() {
            return;
        }

        let json = match std::fs::read_to_string(&db_path) {
            Ok(content) => content,
            Err(e) => {
                let msg = format!("Failed to read database.json: {e}");
                eprintln!("{msg}");
                *self.db_load_error.write().await = Some(msg);
                return;
            }
        };

        let (items, revision, next_id_hint, saved_orders) =
            if let Ok(v1) = serde_json::from_str::<DatabaseFile>(&json) {
                (v1.items, v1.revision, v1.next_id, v1.queue_orders)
            } else if let Ok(legacy_items) = serde_json::from_str::<Vec<DbItem>>(&json) {
                // Preserve a cold backup copy of the legacy database before any v1 write occurs.
                let v0_backup = db_path.with_file_name("database.json.v0.bak");
                if !v0_backup.exists() {
                    if let Err(e) = std::fs::copy(&db_path, &v0_backup) {
                        eprintln!("Failed to create legacy DB backup {}: {e}", v0_backup.display());
                    }
                }
                (legacy_items, 0, 0, HashMap::new())
            } else {
                let msg = format!(
                    "Corrupted database.json at {}; refusing destructive overwrite",
                    db_path.display()
                );
                eprintln!("{msg}");
                *self.db_load_error.write().await = Some(msg);
                return;
            };

        let mut max_id = next_id_hint.saturating_sub(1);
        for item in items {
            if item.id > max_id {
                max_id = item.id;
            }
            // Empty queue stays queueless across restarts (Q06).
            let canonical_queue = self.normalize_queue_id(&item.queue).await;
            let is_completed = item.status_text == "Completed";

            let enum_job = if item.url.starts_with("magnet:?") || item.torrent_mode {
                let t_job = TorrentDownloadJob::new(
                    item.id,
                    item.url,
                    item.file_name,
                    item.save_path,
                    canonical_queue.clone(),
                    item.only_files,
                    Vec::new(),
                    self.torrent_engine.clone(),
                );
                *t_job.total_size.write().await = item.total_size;
                t_job.is_paused.store(true, Ordering::SeqCst);
                t_job.set_manual_pause(item.manual_pause || !is_completed);
                let mut state = t_job.state.write().await;
                let mut status = t_job.status_text.write().await;
                if is_completed {
                    *state = JobState::Completed;
                    *status = "Completed".to_string();
                } else {
                    *state = JobState::Paused;
                    *status = "Paused (Loaded)".to_string();
                }
                drop(status);
                drop(state);
                DownloadJob::Torrent(t_job)
            } else if is_segmented_stream_url(&item.url) {
                let mut m_job = MediaStreamJob::new(
                    item.id,
                    item.url,
                    item.file_name,
                    item.save_path,
                    canonical_queue.clone(),
                    settings.engine.clone(),
                    settings.network.clone(),
                    settings.per_host_settings.clone(),
                    self.bandwidth_limiter.clone(),
                );
                m_job.total_size = item.total_size;
                m_job.is_paused.store(true, Ordering::SeqCst);
                m_job.set_manual_pause(item.manual_pause || !is_completed);
                let mut state = m_job.state.write().await;
                let mut status = m_job.status_text.write().await;
                if is_completed {
                    *state = JobState::Completed;
                    *status = "Completed".to_string();
                } else {
                    *state = JobState::Paused;
                    *status = "Paused (Loaded)".to_string();
                }
                drop(status);
                drop(state);
                DownloadJob::Media(m_job)
            } else {
                let mut job = HttpDownloadJob::new(
                    item.id,
                    item.url,
                    item.file_name,
                    item.user_specified_name,
                    item.save_path,
                    canonical_queue.clone(),
                    settings.engine.clone(),
                    settings.network.clone(),
                    settings.per_host_settings.clone(),
                    self.bandwidth_limiter.clone(),
                );
                job.total_size = item.total_size;
                job.etag = item.etag;
                job.last_modified = item.last_modified;
                job.resume_mode = item.resume_mode;
                job.supports_concurrent = item.resume_mode == ResumeMode::Ranged;
                if !item.parts.is_empty() {
                    *job.parts.write().await = item.parts;
                    job.is_fresh_start.store(false, Ordering::SeqCst);
                }
                job.is_paused.store(true, Ordering::SeqCst);
                job.set_manual_pause(item.manual_pause || !is_completed);
                let mut state = job.state.write().await;
                let mut status = job.status_text.write().await;
                if is_completed {
                    *state = JobState::Completed;
                    *status = "Completed".to_string();
                } else {
                    *state = JobState::Paused;
                    *status = "Paused (Loaded)".to_string();
                }
                drop(status);
                drop(state);
                DownloadJob::Http(job)
            };

            let arc_job = Arc::new(RwLock::new(enum_job));
            self.jobs.write().await.insert(item.id, arc_job);
            if !canonical_queue.is_empty() {
                self.queue_engine.add_item_to_queue(&canonical_queue, item.id).await;
            }
        }

        // Restore persisted queue ordering while preserving any newly encountered items (Q06).
        for (queue_id, saved_ids) in saved_orders {
            let current = self.queue_engine.get_queue_items(&queue_id).await;
            if current.is_empty() {
                continue;
            }
            let current_set: HashSet<u64> = current.iter().copied().collect();
            let mut merged: Vec<u64> = saved_ids
                .into_iter()
                .filter(|id| current_set.contains(id))
                .collect();
            for id in current {
                if !merged.contains(&id) {
                    merged.push(id);
                }
            }
            self.queue_engine.reorder_queue(&queue_id, merged).await;
        }

        *self.last_id.write().await = max_id;
        *self.db_revision.write().await = revision;
        *self.db_load_error.write().await = None;
    }

    pub async fn save_db(&self) -> Result<(), String> {
        // Serialize full database snapshots so concurrent saves never race on rename/revision order.
        let _write_guard = self.db_write_lock.lock().await;
        if let Some(err) = self.db_load_error.read().await.as_ref() {
            return Err(format!("Refusing to overwrite database after load error: {err}"));
        }

        let mut items = Vec::new();
        let jobs = self.jobs.read().await;
        for job in jobs.values() {
            let j = job.read().await;
            let status = j.get_status().await;
            let persisted_status = if j.is_completed().await {
                "Completed".to_string()
            } else {
                status.status_text
            };
            match &*j {
                DownloadJob::Http(h) => {
                    let parts = h.parts.read().await.clone();
                    items.push(DbItem {
                        id: status.id,
                        url: status.url,
                        file_name: status.file_name,
                        save_path: status.save_path,
                        queue: status.queue,
                        status_text: persisted_status,
                        total_size: h.total_size,
                        etag: h.etag.clone(),
                        last_modified: h.last_modified.clone(),
                        resume_mode: h.resume_mode,
                        parts,
                        manual_pause: h.is_manually_paused(),
                        user_specified_name: h.user_specified_name,
                        only_files: None,
                        torrent_mode: false,
                    });
                }
                DownloadJob::Media(m) => {
                    items.push(DbItem {
                        id: status.id,
                        url: status.url,
                        file_name: status.file_name,
                        save_path: status.save_path,
                        queue: status.queue,
                        status_text: persisted_status,
                        total_size: m.total_size,
                        etag: None,
                        last_modified: None,
                        resume_mode: ResumeMode::Unknown,
                        parts: Vec::new(),
                        manual_pause: m.is_manually_paused(),
                        user_specified_name: true,
                        only_files: None,
                        torrent_mode: false,
                    });
                }
                DownloadJob::Torrent(t) => {
                    let only_files = t.only_files.read().await.clone();
                    items.push(DbItem {
                        id: status.id,
                        url: status.url,
                        file_name: status.file_name,
                        save_path: status.save_path,
                        queue: status.queue,
                        status_text: persisted_status,
                        total_size: status.total_size,
                        etag: None,
                        last_modified: None,
                        resume_mode: ResumeMode::Unknown,
                        parts: Vec::new(),
                        manual_pause: t.is_manually_paused(),
                        user_specified_name: true,
                        only_files,
                        torrent_mode: true,
                    });
                }
            }
        }
        drop(jobs);
        items.sort_by_key(|i| i.id);

        let queue_orders = self.queue_engine.snapshot_orders().await;
        let next_id = *self.last_id.read().await + 1;
        let next_rev = {
            let mut rev = self.db_revision.write().await;
            *rev += 1;
            *rev
        };
        let payload = DatabaseFile {
            schema_version: DB_SCHEMA_VERSION,
            revision: next_rev,
            next_id,
            items,
            queue_orders,
        };
        let json = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        let db_path = crate::settings::resolve_config_path("database.json");
        atomic_write_file(&db_path, &json).map_err(|e| {
            let msg = format!("Failed to persist database.json atomically: {e}");
            eprintln!("{msg}");
            msg
        })
    }

    async fn reserve_job_filename(&self, save_path: &str, desired_name: &str) -> String {
        let mut reserved = HashSet::new();
        let jobs = self.jobs.read().await;
        for job_arc in jobs.values() {
            let j = job_arc.read().await;
            let st = j.get_status().await;
            reserved.insert(normalized_destination_key(Path::new(&st.save_path), &st.file_name));
        }
        drop(jobs);
        reserve_unique_filename(Path::new(save_path), desired_name, &reserved)
    }

    pub async fn add_download(
        &self,
        url: String,
        file_name: String,
        save_path: String,
        start_immediately: bool,
        queue: String,
    ) -> Result<u64, String> {
        self.add_download_with_options(url, file_name, save_path, start_immediately, queue, false, None, Vec::new())
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_download_with_options(
        &self,
        url: String,
        file_name: String,
        save_path: String,
        start_immediately: bool,
        queue: String,
        torrent_mode: bool,
        only_files: Option<Vec<usize>>,
        initial_peers: Vec<std::net::SocketAddr>,
    ) -> Result<u64, String> {
        let resolved_queue = if queue.trim().is_empty() {
            let settings = self.settings_manager.get().await;
            if settings.queues.iter().any(|q| q.id == "main") {
                "main".to_string()
            } else {
                String::new()
            }
        } else {
            self.resolve_existing_queue(&queue).await?
        };

        // HTTP/HTTPS .torrent files download as regular files unless torrent_mode is explicitly requested (R10).
        let is_local_torrent = !url.starts_with("http://")
            && !url.starts_with("https://")
            && (url.to_ascii_lowercase().ends_with(".torrent") || url.starts_with("file://"));
        if url.starts_with("magnet:?") || torrent_mode || is_local_torrent {
            return Ok(self
                .add_torrent_download(
                    url,
                    file_name,
                    save_path,
                    start_immediately,
                    resolved_queue,
                    only_files,
                    initial_peers,
                )
                .await);
        }
        if is_segmented_stream_url(&url) {
            return Ok(self
                .add_media_download(url, file_name, save_path, start_immediately, resolved_queue)
                .await);
        }
        Ok(self
            .add_http_download(url, file_name, save_path, start_immediately, resolved_queue)
            .await)
    }

    pub async fn add_media_download(
        &self,
        url: String,
        file_name: String,
        save_path: String,
        start_immediately: bool,
        queue_id: String,
    ) -> u64 {
        let mut id_guard = self.last_id.write().await;
        *id_guard += 1;
        let id = *id_guard;
        drop(id_guard);

        let settings = self.settings_manager.get().await;
        let desired_name = if file_name.trim().is_empty() {
            "stream".to_string()
        } else {
            file_name
        };
        let job = MediaStreamJob::new(
            id,
            url,
            desired_name,
            save_path,
            queue_id.clone(),
            settings.engine.clone(),
            settings.network.clone(),
            settings.per_host_settings.clone(),
            self.bandwidth_limiter.clone(),
        );

        let max_conc = self.queue_max_concurrent(&queue_id).await;
        let running = self.count_running_in_queue(&queue_id).await;
        let start_now = start_immediately && (max_conc == 0 || running < max_conc as usize);

        if !start_immediately {
            job.is_paused.store(true, Ordering::SeqCst);
            job.set_deferred(true);
            *job.state.write().await = JobState::Queued;
            *job.status_text.write().await = "Added to queue".to_string();
        } else if !start_now {
            job.is_paused.store(true, Ordering::SeqCst);
            job.set_deferred(false);
            *job.state.write().await = JobState::Queued;
            *job.status_text.write().await = "Waiting in queue".to_string();
        }

        let job_clone = job.clone();
        let arc_job = Arc::new(RwLock::new(DownloadJob::Media(job)));
        self.jobs.write().await.insert(id, arc_job.clone());

        if !queue_id.is_empty() {
            self.queue_engine.add_item_to_queue(&queue_id, id).await;
            if start_now {
                self.queue_engine.mark_queue_active_work(&queue_id).await;
            }
        }
        let _ = self.save_db().await;

        if start_now {
            self.spawn_media_transfer(arc_job, job_clone);
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_torrent_download(
        &self,
        source_uri: String,
        file_name: String,
        save_path: String,
        start_immediately: bool,
        queue_id: String,
        only_files: Option<Vec<usize>>,
        initial_peers: Vec<std::net::SocketAddr>,
    ) -> u64 {
        let mut id_guard = self.last_id.write().await;
        *id_guard += 1;
        let id = *id_guard;
        drop(id_guard);

        let t_job = TorrentDownloadJob::new(
            id,
            source_uri,
            file_name,
            save_path,
            queue_id.clone(),
            only_files,
            initial_peers,
            self.torrent_engine.clone(),
        );

        let max_conc = self.queue_max_concurrent(&queue_id).await;
        let running = self.count_running_in_queue(&queue_id).await;
        let start_now = start_immediately && (max_conc == 0 || running < max_conc as usize);

        if !start_immediately {
            t_job.is_paused.store(true, Ordering::SeqCst);
            t_job.set_deferred(true);
            *t_job.state.write().await = JobState::Queued;
            *t_job.status_text.write().await = "Added to queue".to_string();
        } else if !start_now {
            t_job.is_paused.store(true, Ordering::SeqCst);
            t_job.set_deferred(false);
            *t_job.state.write().await = JobState::Queued;
            *t_job.status_text.write().await = "Waiting in queue".to_string();
        } else {
            *t_job.state.write().await = JobState::Starting;
            *t_job.status_text.write().await = "Waiting for peers (0 peers)".to_string();
        }

        let job_clone = t_job.clone();
        let arc_job = Arc::new(RwLock::new(DownloadJob::Torrent(t_job)));
        self.jobs.write().await.insert(id, arc_job.clone());

        if !queue_id.is_empty() {
            self.queue_engine.add_item_to_queue(&queue_id, id).await;
            if start_now {
                self.queue_engine.mark_queue_active_work(&queue_id).await;
            }
        }
        let _ = self.save_db().await;

        if start_now {
            self.spawn_torrent_transfer(arc_job, job_clone);
        }
        id
    }

    pub async fn select_torrent_files(&self, id: u64, only_files: Vec<usize>) -> Result<(), String> {
        let Some(arc_job) = self.jobs.read().await.get(&id).cloned() else {
            return Err(format!("Download {id} not found"));
        };
        let res = {
            let job = arc_job.read().await;
            match &*job {
                DownloadJob::Torrent(t) => t.update_selected_files(only_files).await,
                _ => Err(format!("Download {id} is not a torrent job")),
            }
        };
        if res.is_ok() {
            let _ = self.save_db().await;
        }
        res
    }

    pub async fn add_http_download(
        &self,
        url: String,
        file_name: String,
        save_path: String,
        start_immediately: bool,
        queue_id: String,
    ) -> u64 {
        let mut id_guard = self.last_id.write().await;
        *id_guard += 1;
        let id = *id_guard;
        drop(id_guard);

        let settings = self.settings_manager.get().await;
        let user_specified_name = !file_name.trim().is_empty();
        let reserved_name = self.reserve_job_filename(&save_path, &file_name).await;

        let job = HttpDownloadJob::new(
            id,
            url,
            reserved_name,
            user_specified_name,
            save_path,
            queue_id.clone(),
            settings.engine.clone(),
            settings.network.clone(),
            settings.per_host_settings.clone(),
            self.bandwidth_limiter.clone(),
        );

        let max_conc = self.queue_max_concurrent(&queue_id).await;
        let running = self.count_running_in_queue(&queue_id).await;
        let start_now = start_immediately && (max_conc == 0 || running < max_conc as usize);

        if !start_immediately {
            // Download Later stays deferred until explicit Queue Start or Resume (Q01).
            job.is_paused.store(true, Ordering::SeqCst);
            job.set_deferred(true);
            *job.state.write().await = JobState::Queued;
            *job.status_text.write().await = "Added to queue".to_string();
        } else if !start_now {
            // Capacity full: wait in queue for next free slot (Q04).
            job.is_paused.store(true, Ordering::SeqCst);
            job.set_deferred(false);
            *job.state.write().await = JobState::Queued;
            *job.status_text.write().await = "Waiting in queue".to_string();
        }

        let job_clone = job.clone();
        let arc_job = Arc::new(RwLock::new(DownloadJob::Http(job)));

        let mut jobs = self.jobs.write().await;
        jobs.insert(id, arc_job.clone());
        drop(jobs);

        if !queue_id.is_empty() {
            self.queue_engine.add_item_to_queue(&queue_id, id).await;
            if start_now {
                self.queue_engine.mark_queue_active_work(&queue_id).await;
            }
        }
        let _ = self.save_db().await;

        if start_now {
            self.spawn_http_transfer(arc_job, job_clone, true);
        }

        id
    }

    pub async fn delete_job(&self, id: u64, delete_from_disk: bool) -> Result<(), String> {
        let mut jobs = self.jobs.write().await;
        let Some(arc_job) = jobs.remove(&id) else {
            return Err(format!("Download {id} not found"));
        };
        {
            let mut job = arc_job.write().await;
            let status = job.get_status().await;
            let was_completed = job.is_completed().await;

            // Never cancel/delete a completed file unless the caller explicitly asked to delete from disk.
            if !was_completed {
                job.cancel().await;
            }

            if delete_from_disk {
                if let DownloadJob::Torrent(t) = &*job {
                    t.remove_from_session(true).await;
                }
                let saver = TransactionalFileSaver::new(std::path::PathBuf::from(&status.save_path));
                if let Err(e) = saver.delete_temp_file_for_job(status.id, &status.file_name).await {
                    eprintln!("Failed to delete temp file for job {id}: {e}");
                }
                if let Err(e) = saver.delete_final_file(&status.file_name).await {
                    eprintln!("Failed to delete final file for job {id}: {e}");
                }
                if let DownloadJob::Media(m) = &*job {
                    let _ = tokio::fs::remove_dir_all(m.staging_dir()).await;
                }
            } else if let DownloadJob::Torrent(t) = &*job {
                t.remove_from_session(false).await;
            }
        }
        drop(jobs);
        self.queue_engine.remove_item(id).await;
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn move_job_to_queue(&self, id: u64, queue_id: &str) -> Result<(), String> {
        let canonical_queue = self.resolve_existing_queue(queue_id).await?;
        let jobs = self.jobs.read().await;
        let Some(arc_job) = jobs.get(&id) else {
            return Err(format!("Download {id} not found"));
        };
        {
            let mut job = arc_job.write().await;
            job.set_queue(canonical_queue.clone()).await;
        }
        drop(jobs);
        self.queue_engine.remove_item(id).await;
        if !canonical_queue.is_empty() {
            self.queue_engine.add_item_to_queue(&canonical_queue, id).await;
        }
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn reorder_queue(&self, queue_id: &str, item_ids: Vec<u64>) -> Result<(), String> {
        let canonical = self.resolve_existing_queue(queue_id).await?;
        if canonical.is_empty() {
            return Err("Queue ID is required".to_string());
        }
        self.queue_engine.reorder_queue(&canonical, item_ids).await;
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn start_queue(&self, queue_id: &str) -> Result<(), String> {
        let canonical = self.resolve_existing_queue(queue_id).await?;
        if canonical.is_empty() {
            return Err("Queue ID is required".to_string());
        }
        let item_ids = self.queue_engine.get_queue_items(&canonical).await;
        {
            let jobs = self.jobs.read().await;
            for id in item_ids {
                if let Some(job_arc) = jobs.get(&id) {
                    let j = job_arc.read().await;
                    // Release deferred "Download Later" items in this queue, but preserve manual pauses and failures.
                    if j.state().await == JobState::Queued && !j.is_manually_paused() {
                        j.set_deferred(false);
                    }
                }
            }
        }
        self.queue_engine.set_queue_running(&canonical, true).await;
        self.process_queues().await;
        Ok(())
    }

    pub async fn stop_queue(&self, queue_id: &str) -> Result<(), String> {
        let canonical = self.resolve_existing_queue(queue_id).await?;
        if canonical.is_empty() {
            return Err("Queue ID is required".to_string());
        }
        self.queue_engine.set_queue_running(&canonical, false).await;
        let item_ids = self.queue_engine.get_queue_items(&canonical).await;
        for id in item_ids {
            let job_arc = self.jobs.read().await.get(&id).cloned();
            if let Some(arc) = job_arc {
                let mut j = arc.write().await;
                if matches!(j.state().await, JobState::Starting | JobState::Downloading) {
                    j.pause().await;
                    // Stopped by queue (not individual manual pause) so next Start Queue can resume it.
                    match &mut *j {
                        DownloadJob::Http(h) => {
                            *h.state.write().await = JobState::Queued;
                            h.set_deferred(true);
                            h.set_manual_pause(false);
                            *h.status_text.write().await = "Paused".to_string();
                        }
                        DownloadJob::Media(m) => {
                            *m.state.write().await = JobState::Queued;
                            m.set_deferred(true);
                            m.set_manual_pause(false);
                            *m.status_text.write().await = "Paused".to_string();
                        }
                        DownloadJob::Torrent(t) => {
                            *t.state.write().await = JobState::Queued;
                            t.set_deferred(true);
                            t.set_manual_pause(false);
                            *t.status_text.write().await = "Paused".to_string();
                        }
                    }
                }
            }
        }
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn empty_queue(&self, queue_id: &str) -> Result<(), String> {
        let canonical = self.resolve_existing_queue(queue_id).await?;
        if canonical.is_empty() {
            return Err("Queue ID is required".to_string());
        }
        let item_ids = self.queue_engine.get_queue_items(&canonical).await;
        for id in item_ids {
            let jobs_guard = self.jobs.read().await;
            if let Some(job_arc) = jobs_guard.get(&id) {
                let mut j = job_arc.write().await;
                j.set_queue(String::new()).await;
            }
        }
        self.queue_engine.reorder_queue(&canonical, Vec::new()).await;
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn remove_queue(&self, queue_id: &str) {
        self.queue_engine.remove_queue(queue_id).await;
    }

    pub async fn set_job_speed_limit(&self, id: u64, speed_limit: u64) -> Result<(), String> {
        let jobs = self.jobs.read().await;
        let Some(arc_job) = jobs.get(&id) else {
            return Err(format!("Download {id} not found"));
        };
        let job = arc_job.read().await;
        job.set_speed_limit(speed_limit);
        Ok(())
    }

    pub async fn get_all_status(&self) -> Vec<JobStatus> {
        let mut statuses = Vec::new();
        let jobs = self.jobs.read().await;
        let settings = self.settings_manager.get().await;

        for job in jobs.values() {
            let j = job.read().await;
            let mut st = j.get_status().await;

            // Track deleted files on disk if enabled
            if settings.engine.track_deleted_files && st.status_text == "Completed" {
                let full_path = Path::new(&st.save_path).join(&st.file_name);
                if !full_path.exists() {
                    st.status_text = "Missing from disk".to_string();
                }
            }

            statuses.push(st);
        }
        statuses.sort_by_key(|s| s.id);
        statuses
    }

    pub async fn pause_job(&self, id: u64) -> Result<(), String> {
        let Some(job_arc) = self.jobs.read().await.get(&id).cloned() else {
            return Err(format!("Download {id} not found"));
        };
        let mut job = job_arc.write().await;
        if !job.state().await.is_terminal() {
            job.set_manual_pause(true);
            job.pause().await;
        }
        drop(job);
        let _ = self.save_db().await;
        Ok(())
    }

    pub async fn resume_job(&self, id: u64) -> Result<(), String> {
        let Some(job_arc) = self.jobs.read().await.get(&id).cloned() else {
            return Err(format!("Download {id} not found"));
        };

        let mut to_spawn: Option<(HttpDownloadJob, bool)> = None;
        let mut media_to_spawn: Option<MediaStreamJob> = None;
        let mut torrent_to_spawn: Option<TorrentDownloadJob> = None;
        let queue_id_for_check = {
            let j = job_arc.read().await;
            let st = j.state().await;
            if st.is_terminal() || matches!(st, JobState::Starting | JobState::Downloading) {
                return Ok(());
            }
            j.get_status().await.queue
        };

        let max_conc = self.queue_max_concurrent(&queue_id_for_check).await;
        let running = self.count_running_in_queue(&queue_id_for_check).await;
        let has_slot = max_conc == 0 || running < max_conc as usize;

        {
            let mut job = job_arc.write().await;
            let prev_state = job.state().await;
            if prev_state.is_terminal() || matches!(prev_state, JobState::Starting | JobState::Downloading) {
                return Ok(());
            }
            job.set_manual_pause(false);
            job.set_deferred(false);

            match &mut *job {
                DownloadJob::Http(h) => {
                    if !has_slot {
                        h.is_paused.store(true, Ordering::SeqCst);
                        *h.state.write().await = JobState::Queued;
                        *h.status_text.write().await = "Waiting in queue".to_string();
                    } else {
                        h.is_paused.store(false, Ordering::SeqCst);
                        *h.state.write().await = JobState::Starting;
                        *h.status_text.write().await = "Resuming...".to_string();
                        let needs_probe = prev_state == JobState::Failed
                            || (h.total_size.is_none() && h.parts.read().await.is_empty());
                        to_spawn = Some((h.clone(), needs_probe));
                    }
                }
                DownloadJob::Media(m) => {
                    if !has_slot {
                        m.is_paused.store(true, Ordering::SeqCst);
                        *m.state.write().await = JobState::Queued;
                        *m.status_text.write().await = "Waiting in queue".to_string();
                    } else {
                        m.is_paused.store(false, Ordering::SeqCst);
                        *m.state.write().await = JobState::Starting;
                        *m.status_text.write().await = "Resuming stream...".to_string();
                        media_to_spawn = Some(m.clone());
                    }
                }
                DownloadJob::Torrent(t) => {
                    if !has_slot {
                        t.is_paused.store(true, Ordering::SeqCst);
                        *t.state.write().await = JobState::Queued;
                        *t.status_text.write().await = "Waiting in queue".to_string();
                    } else {
                        t.is_paused.store(false, Ordering::SeqCst);
                        *t.state.write().await = JobState::Starting;
                        *t.status_text.write().await = "Resuming torrent...".to_string();
                        torrent_to_spawn = Some(t.clone());
                    }
                }
            }
        }

        if let Some((job_clone, needs_probe)) = to_spawn {
            if !queue_id_for_check.is_empty() {
                self.queue_engine.mark_queue_active_work(&queue_id_for_check).await;
            }
            self.spawn_http_transfer(job_arc, job_clone, needs_probe);
        } else if let Some(media_clone) = media_to_spawn {
            if !queue_id_for_check.is_empty() {
                self.queue_engine.mark_queue_active_work(&queue_id_for_check).await;
            }
            self.spawn_media_transfer(job_arc, media_clone);
        } else if let Some(torrent_clone) = torrent_to_spawn {
            if !queue_id_for_check.is_empty() {
                self.queue_engine.mark_queue_active_work(&queue_id_for_check).await;
            }
            self.spawn_torrent_transfer(job_arc, torrent_clone);
        } else if !queue_id_for_check.is_empty() {
            self.queue_engine.set_queue_running(&queue_id_for_check, true).await;
            self.process_queues().await;
        }
        Ok(())
    }

    pub async fn pause_all(&self) {
        // Stop all queues first so the background dispatcher cannot immediately re-start paused items.
        let settings = self.settings_manager.get().await;
        for q_cfg in &settings.queues {
            self.queue_engine.set_queue_running(&q_cfg.id, false).await;
        }
        let jobs = self.jobs.read().await;
        for job_arc in jobs.values() {
            let mut job = job_arc.write().await;
            if !job.state().await.is_terminal() {
                job.set_manual_pause(true);
                job.pause().await;
            }
        }
        drop(jobs);
        let _ = self.save_db().await;
    }

    pub async fn delete_completed(&self) {
        // Only remove completed records from history; never invoke cancel() or remove files on disk.
        let mut jobs = self.jobs.write().await;
        let mut ids_to_remove = Vec::new();
        for (id, job_arc) in jobs.iter() {
            let job = job_arc.read().await;
            if job.is_completed().await || job.get_status().await.status_text == "Completed" {
                ids_to_remove.push(*id);
            }
        }
        for id in ids_to_remove {
            jobs.remove(&id);
            self.queue_engine.remove_item(id).await;
        }
        drop(jobs);
        let _ = self.save_db().await;
    }

    /// Computes SHA-256 or MD5 using a bounded 64 KiB streaming buffer (never loads full file into RAM) (R11).
    pub fn calculate_checksum(file_path: &str, algorithm: &str) -> Result<String, String> {
        let file = std::fs::File::open(file_path).map_err(|e| e.to_string())?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut buf = [0u8; 64 * 1024];

        match algorithm.to_lowercase().as_str() {
            "sha256" => {
                let mut hasher = Sha256::new();
                loop {
                    let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                Ok(hex::encode(hasher.finalize()))
            }
            "md5" => {
                let mut hasher = Md5::new();
                loop {
                    let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                Ok(hex::encode(hasher.finalize()))
            }
            _ => Err(format!("Unsupported algorithm: {algorithm}")),
        }
    }
}
