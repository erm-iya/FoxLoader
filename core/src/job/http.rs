use crate::bandwidth::BandwidthLimiter;
use crate::job::{JobState, ResumeMode};
use crate::network::{build_http_client_async, resolve_transfer_policy, Socks5Bridge, TransferPolicy};
use crate::settings::{DownloadEngineSettings, NetworkSettings, PerHostSetting};
use crate::storage::TransactionalFileSaver;
use reqwest::{header, Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::{Mutex, RwLock};
use tokio::time::{Duration, Instant};

/// Half-open byte range `[start, end_exclusive)` where `written` is the next unwritten offset.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RangedPart {
    pub start: u64,
    pub end_exclusive: Option<u64>,
    pub written: u64,
    pub is_blind: bool,
    pub is_completed: bool,
    #[serde(skip)]
    pub is_active: bool,
    #[serde(skip)]
    pub in_flight_end: u64,
    #[serde(skip)]
    pub failed_attempts: u32,
}

impl RangedPart {
    pub fn bounded(start: u64, end_exclusive: u64) -> Self {
        Self {
            start,
            end_exclusive: Some(end_exclusive),
            written: start,
            is_blind: false,
            is_completed: start >= end_exclusive,
            is_active: false,
            in_flight_end: start,
            failed_attempts: 0,
        }
    }

    pub fn single_stream(expected_len: Option<u64>) -> Self {
        Self {
            start: 0,
            end_exclusive: expected_len,
            written: 0,
            is_blind: true,
            is_completed: false,
            is_active: false,
            in_flight_end: 0,
            failed_attempts: 0,
        }
    }

    pub fn remaining(&self) -> Option<u64> {
        let floor = self.written.max(self.in_flight_end);
        self.end_exclusive.map(|end| end.saturating_sub(floor))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentRangeHeader {
    pub start: u64,
    pub end_inclusive: u64,
    pub total: Option<u64>,
}

/// Parses `Content-Range: bytes <start>-<end>/<total|*>` strictly.
pub fn parse_content_range(value: &str) -> Option<ContentRangeHeader> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = range_part.split_once('-')?;
    let start: u64 = start_s.trim().parse().ok()?;
    let end_inclusive: u64 = end_s.trim().parse().ok()?;
    if end_inclusive < start {
        return None;
    }
    let total = if total_part.trim() == "*" {
        None
    } else {
        let t: u64 = total_part.trim().parse().ok()?;
        if end_inclusive >= t {
            return None;
        }
        Some(t)
    };
    Some(ContentRangeHeader {
        start,
        end_inclusive,
        total,
    })
}

/// Verifies gap-free, non-overlapping coverage of `[0, expected_total)`.
pub fn verify_complete_coverage(parts: &[RangedPart], expected_total: Option<u64>) -> Result<u64, String> {
    if parts.is_empty() {
        return Err("No parts recorded for transfer".to_string());
    }
    if parts.iter().any(|p| !p.is_completed) {
        return Err("One or more transfer parts are incomplete".to_string());
    }

    match expected_total {
        Some(0) => {
            let max_written = parts.iter().map(|p| p.written).max().unwrap_or(0);
            if max_written != 0 {
                return Err(format!("Zero-byte file unexpectedly wrote {max_written} bytes"));
            }
            Ok(0)
        }
        Some(total) => {
            let mut sorted: Vec<&RangedPart> = parts.iter().collect();
            sorted.sort_by_key(|p| p.start);
            let mut cursor = 0u64;
            for part in sorted {
                if part.start != cursor {
                    return Err(format!(
                        "Coverage gap or overlap at byte {cursor} (part starts at {})",
                        part.start
                    ));
                }
                let end = part.end_exclusive.unwrap_or(part.written);
                if part.written != end {
                    return Err(format!(
                        "Part [{}, {}) stopped early at {}",
                        part.start, end, part.written
                    ));
                }
                cursor = end;
            }
            if cursor != total {
                return Err(format!(
                    "Coverage ended at {cursor} instead of expected total {total}"
                ));
            }
            Ok(total)
        }
        None => {
            if parts.len() != 1 {
                return Err("Unknown-length transfer cannot have multiple parts".to_string());
            }
            Ok(parts[0].written)
        }
    }
}

#[derive(Clone)]
pub struct HttpDownloadJob {
    pub id: u64,
    pub url: String,
    pub file_name: String,
    pub user_specified_name: bool,
    pub save_path: String,
    pub queue_name: Arc<RwLock<String>>,
    pub parts: Arc<RwLock<Vec<RangedPart>>>,
    pub total_size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub supports_concurrent: bool,
    pub resume_mode: ResumeMode,
    pub state: Arc<RwLock<JobState>>,
    pub run_id: Arc<AtomicU64>,
    pub is_fresh_start: Arc<AtomicBool>,
    pub manual_pause: Arc<AtomicBool>,
    pub deferred: Arc<AtomicBool>,
    pub status_text: Arc<RwLock<String>>,
    pub is_paused: Arc<AtomicBool>,
    pub job_speed_limit: Arc<AtomicU64>,
    limiter: BandwidthLimiter,
    policy: TransferPolicy,
    network_settings: NetworkSettings,
    client: Arc<RwLock<Option<(Client, Option<Arc<Socks5Bridge>>)>>>,
    engine_settings: DownloadEngineSettings,
}

impl HttpDownloadJob {
    pub fn new(
        id: u64,
        url: String,
        file_name: String,
        user_specified_name: bool,
        save_path: String,
        queue_name: String,
        engine_settings: DownloadEngineSettings,
        network_settings: NetworkSettings,
        per_host: Vec<PerHostSetting>,
        limiter: BandwidthLimiter,
    ) -> Self {
        let policy = resolve_transfer_policy(&url, &engine_settings, &per_host);

        Self {
            id,
            url,
            file_name,
            user_specified_name,
            save_path,
            queue_name: Arc::new(RwLock::new(queue_name)),
            parts: Arc::new(RwLock::new(Vec::new())),
            total_size: None,
            etag: None,
            last_modified: None,
            supports_concurrent: false,
            resume_mode: ResumeMode::Unknown,
            state: Arc::new(RwLock::new(JobState::Starting)),
            run_id: Arc::new(AtomicU64::new(0)),
            is_fresh_start: Arc::new(AtomicBool::new(true)),
            manual_pause: Arc::new(AtomicBool::new(false)),
            deferred: Arc::new(AtomicBool::new(false)),
            status_text: Arc::new(RwLock::new("Starting...".to_string())),
            is_paused: Arc::new(AtomicBool::new(false)),
            job_speed_limit: Arc::new(AtomicU64::new(0)),
            limiter,
            policy,
            network_settings,
            client: Arc::new(RwLock::new(None)),
            engine_settings,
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
    }

    pub fn temp_path(&self) -> std::path::PathBuf {
        let saver = TransactionalFileSaver::new(std::path::PathBuf::from(&self.save_path));
        saver.get_temp_path_for_job(self.id, &self.file_name)
    }

    async fn require_client(&self) -> Result<(Client, Option<Arc<Socks5Bridge>>), String> {
        if let Some(existing) = self.client.read().await.as_ref() {
            return Ok(existing.clone());
        }
        let resolved = build_http_client_async(
            &self.url,
            &self.engine_settings,
            &self.network_settings,
            &self.policy,
        )
        .await?;
        let pair = (resolved.client, resolved.bridge);
        *self.client.write().await = Some(pair.clone());
        Ok(pair)
    }

    /// Emulates modern browser request headers and applies per-host User-Agent and Basic Auth.
    pub fn build_browser_request(&self, client: &Client, method: Method) -> reqwest::RequestBuilder {
        let mut req = client
            .request(method, &self.url)
            .header(header::USER_AGENT, &self.policy.user_agent)
            .header(
                header::ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
            )
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9,fa;q=0.8")
            .header("sec-ch-ua", "\"Google Chrome\";v=\"131\", \"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\"")
            .header("sec-ch-ua-mobile", "?0")
            .header("sec-ch-ua-platform", "\"Windows\"")
            .header("sec-fetch-dest", "empty")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-site", "cross-site");

        if let Some((ref user, ref pass)) = self.policy.basic_auth {
            req = req.basic_auth(user, pass.as_deref());
        }
        req
    }

    async fn probe_source(&self) -> Result<SourceProbe, String> {
        let (client, _bridge) = self.require_client().await?;
        let client = &client;

        let head_req = self
            .build_browser_request(client, Method::HEAD)
            .header(header::RANGE, "bytes=0-255")
            .build()
            .map_err(|e| e.to_string())?;

        let head_res = client.execute(head_req).await;

        // Fallback to GET bytes=0-255 only when HEAD is rejected with 403/405 or transport error.
        let res = match head_res {
            Ok(r) if r.status().is_success() => r,
            Ok(r) if r.status() == StatusCode::METHOD_NOT_ALLOWED || r.status() == StatusCode::FORBIDDEN => {
                let get_req = self
                    .build_browser_request(client, Method::GET)
                    .header(header::RANGE, "bytes=0-255")
                    .build()
                    .map_err(|e| e.to_string())?;
                client.execute(get_req).await.map_err(|e| e.to_string())?
            }
            Ok(r) => return Err(format!("Server returned HTTP {}", r.status())),
            Err(e) => {
                // Retry once via GET probe only if HEAD failed at protocol level.
                let get_req = self
                    .build_browser_request(client, Method::GET)
                    .header(header::RANGE, "bytes=0-255")
                    .build()
                    .map_err(|err| err.to_string())?;
                client
                    .execute(get_req)
                    .await
                    .map_err(|_| format!("Connection error: {e}"))?
            }
        };

        let status = res.status();
        if !status.is_success() {
            return Err(format!("Server returned HTTP {}", status));
        }

        let cd_name = res
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(extract_filename_from_content_disposition);

        let mut total_size = res
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        let etag = res
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let last_modified = res
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let mut supports_range = status == StatusCode::PARTIAL_CONTENT;
        if let Some(ar) = res.headers().get(header::ACCEPT_RANGES) {
            if ar.to_str().unwrap_or("").eq_ignore_ascii_case("bytes") {
                supports_range = true;
            }
        }
        if let Some(cr) = res
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
        {
            if let Some(t) = cr.total {
                total_size = Some(t);
            }
            supports_range = true;
        }

        Ok(SourceProbe {
            cd_name,
            total_size,
            etag,
            last_modified,
            supports_range,
        })
    }

    pub async fn fetch_info_and_validate(&mut self) -> Result<(), String> {
        let probe = self.probe_source().await?;

        // Explicit user-supplied filename takes precedence over server Content-Disposition (R04).
        if !self.user_specified_name {
            if let Some(parsed) = probe.cd_name {
                self.file_name = TransactionalFileSaver::sanitize_filename(&parsed);
            }
        }

        self.total_size = probe.total_size;
        self.etag = probe.etag;
        self.last_modified = probe.last_modified;
        self.supports_concurrent = probe.supports_range && matches!(self.total_size, Some(n) if n > 0);
        self.resume_mode = if self.supports_concurrent {
            ResumeMode::Ranged
        } else {
            ResumeMode::Restart
        };

        Ok(())
    }

    /// Re-verifies source identity (ETag/Last-Modified/length) before resuming persisted ranges (R03).
    async fn verify_resume_metadata(&self) -> Result<(), String> {
        let probe = self.probe_source().await?;
        if let (Some(prev), Some(curr)) = (&self.etag, &probe.etag) {
            if prev != curr {
                return Err(format!(
                    "Source changed on server (ETag {prev} -> {curr}); restart required"
                ));
            }
        } else if self.etag.is_none() {
            if let (Some(prev), Some(curr)) = (&self.last_modified, &probe.last_modified) {
                if prev != curr {
                    return Err(format!(
                        "Source changed on server (Last-Modified {prev} -> {curr}); restart required"
                    ));
                }
            }
        }
        if let (Some(prev_len), Some(curr_len)) = (self.total_size, probe.total_size) {
            if prev_len != curr_len {
                return Err(format!(
                    "Source size changed on server ({prev_len} -> {curr_len}); restart required"
                ));
            }
        }
        if !probe.supports_range {
            return Err("Server no longer supports Range requests; restart required".to_string());
        }
        Ok(())
    }
}

struct SourceProbe {
    cd_name: Option<String>,
    total_size: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
    supports_range: bool,
}

fn extract_filename_from_content_disposition(cd: &str) -> Option<String> {
    if let Some(pos) = cd.find("filename*=") {
        let part = &cd[pos + 10..];
        let cleaned = part.trim_matches(|c| c == ' ' || c == ';' || c == '"');
        if let Some(quote_pos) = cleaned.rfind("''") {
            let encoded = &cleaned[quote_pos + 2..];
            if let Ok(decoded) = urlencoding::decode(encoded) {
                return Some(decoded.to_string());
            }
        }
    }
    if let Some(pos) = cd.find("filename=") {
        let part = &cd[pos + 9..];
        let end = part.find(';').unwrap_or(part.len());
        let name = part[..end].trim_matches(|c| c == ' ' || c == '"' || c == '\'');
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

async fn cancellable_sleep<F>(duration: Duration, is_cancelled: F) -> bool
where
    F: Fn() -> bool,
{
    let deadline = Instant::now() + duration;
    loop {
        if is_cancelled() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        tokio::time::sleep((deadline - now).min(Duration::from_millis(25))).await;
    }
}

impl HttpDownloadJob {
    pub async fn boot(&mut self) {
        let _ = self.boot_inner(false).await;
    }

    /// Runs the download and optionally leaves `status_text` as `"Finalizing..."` until the
    /// manager durably flushes `database.json`, closing the crash window after rename.
    pub async fn boot_for_manager(&mut self) -> bool {
        self.boot_inner(true).await
    }

    async fn boot_inner(&mut self, defer_completed_text: bool) -> bool {
        if self.state().await.is_terminal() {
            return false;
        }

        let (client, _bridge_guard) = match self.require_client().await {
            Ok(pair) => pair,
            Err(err) => {
                *self.state.write().await = JobState::Failed;
                *self.status_text.write().await = format!("Network Error: {err}");
                self.is_paused.store(true, Ordering::SeqCst);
                return false;
            }
        };

        let saver = TransactionalFileSaver::new(std::path::PathBuf::from(&self.save_path));
        let temp_path = saver.get_temp_path_for_job(self.id, &self.file_name);

        // Guard against recreating a blank sparse file over an already-completed output (C01).
        {
            let parts = self.parts.read().await;
            if !parts.is_empty() && parts.iter().all(|p| p.is_completed) && !temp_path.exists() {
                if saver.get_final_path(&self.file_name).exists() {
                    *self.state.write().await = JobState::Completed;
                    *self.status_text.write().await = "Completed".to_string();
                } else {
                    *self.state.write().await = JobState::Failed;
                    *self.status_text.write().await = "Missing temporary and final files".to_string();
                }
                return false;
            }
        }

        // If resuming persisted parts, verify source ETag/Last-Modified/size before mixing bytes (R03).
        let has_existing_parts = !self.parts.read().await.is_empty();
        if has_existing_parts && !self.is_fresh_start.load(Ordering::SeqCst) {
            if self.resume_mode == ResumeMode::Ranged && temp_path.exists() {
                if let Err(err) = self.verify_resume_metadata().await {
                    *self.state.write().await = JobState::Failed;
                    *self.status_text.write().await = format!("Resume Error: {err}");
                    self.is_paused.store(true, Ordering::SeqCst);
                    return false;
                }
            } else if self.resume_mode != ResumeMode::Ranged || !temp_path.exists() {
                // Persisted part map is not resumable: reset cleanly to a fresh start.
                self.parts.write().await.clear();
                self.is_fresh_start.store(true, Ordering::SeqCst);
            }
        }

        // Allow at most one automatic fallback from multi-part Range to single-stream on unexpected 200 OK (C03a).
        for attempt_mode in 0..2u8 {
            let my_run = self.run_id.fetch_add(1, Ordering::SeqCst) + 1;
            *self.state.write().await = JobState::Downloading;
            eprintln!("Booting FoxLoader job {} [{}] run={}", self.id, self.file_name, my_run);

            let thread_count = if self.supports_concurrent {
                self.policy.threads.clamp(1, 32) as usize
            } else {
                1
            };

            let single_stream = {
                let mut parts = self.parts.write().await;
                if parts.is_empty() {
                    if self.supports_concurrent && matches!(self.total_size, Some(n) if n > 0) {
                        let total = self.total_size.unwrap();
                        let count = if total < (self.engine_settings.min_part_size * thread_count as u64) {
                            1
                        } else {
                            thread_count
                        };
                        let chunk_size = total / (count as u64);
                        for i in 0..count {
                            let start = (i as u64) * chunk_size;
                            let end_exclusive = if i == count - 1 {
                                total
                            } else {
                                ((i + 1) as u64) * chunk_size
                            };
                            parts.push(RangedPart::bounded(start, end_exclusive));
                        }
                        *self.status_text.write().await = format!("Downloading ({} chunks)", count);
                        eprintln!("Split into {} parts for {}", count, self.id);
                        false
                    } else {
                        parts.push(RangedPart::single_stream(self.total_size));
                        *self.status_text.write().await = "Downloading (Single Stream)".to_string();
                        true
                    }
                } else {
                    for p in parts.iter_mut() {
                        p.is_active = false;
                        p.in_flight_end = p.written;
                        p.failed_attempts = 0;
                    }
                    let blind = parts.len() == 1 && parts[0].is_blind;
                    if blind {
                        *self.status_text.write().await = "Downloading (Single Stream)".to_string();
                    } else {
                        *self.status_text.write().await = format!("Downloading ({} chunks)", parts.len());
                    }
                    blind
                }
            };

            let fresh_start = self.is_fresh_start.swap(false, Ordering::SeqCst);
            let prealloc_size = if single_stream { 0 } else { self.total_size.unwrap_or(0) };

            let file = match saver
                .create_sparse_file_for_job(self.id, &self.file_name, prealloc_size, fresh_start)
                .await
            {
                Ok(f) => Arc::new(Mutex::new(f)),
                Err(e) => {
                    eprintln!("Failed to create sparse file: {}", e);
                    *self.state.write().await = JobState::Failed;
                    *self.status_text.write().await = format!("Disk Error: {}", e);
                    self.is_paused.store(true, Ordering::SeqCst);
                    return false;
                }
            };

            let workers = if single_stream { 1 } else { thread_count };
            let fallback_single_stream = Arc::new(AtomicBool::new(false));
            let transfer_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let mut handles = Vec::with_capacity(workers);

            for _ in 0..workers {
                let p_arc = Arc::clone(&self.parts);
                let c = client.clone();
                let u = self.url.clone();
                let f_arc = Arc::clone(&file);
                let p_paused_worker = Arc::clone(&self.is_paused);
                let run_worker = Arc::clone(&self.run_id);
                let fallback_worker = Arc::clone(&fallback_single_stream);
                let err_worker = Arc::clone(&transfer_error);
                let limiter_worker = self.limiter.clone();
                let job_speed_worker = Arc::clone(&self.job_speed_limit);
                let policy_worker = self.policy.clone();
                let expected_total = self.total_size;
                let expected_etag = self.etag.clone();
                let expected_lm = self.last_modified.clone();
                let job_id = self.id;
                let retry_max = self.engine_settings.auto_retry_count;
                let retry_delay = self.engine_settings.auto_retry_interval_secs.max(1);
                let dynamic_split = self.engine_settings.dynamic_parts && !single_stream;
                let min_part_size = self.engine_settings.min_part_size;

                handles.push(tokio::spawn(async move {
                    let is_stopped = || {
                        p_paused_worker.load(Ordering::SeqCst)
                            || run_worker.load(Ordering::SeqCst) != my_run
                            || fallback_worker.load(Ordering::SeqCst)
                    };

                    loop {
                        if is_stopped() {
                            break;
                        }
                        if err_worker.lock().await.is_some() {
                            break;
                        }

                        let mut target: Option<(usize, u64, Option<u64>, bool)> = None;
                        {
                            let mut p_lock = p_arc.write().await;
                            for (i, p) in p_lock.iter_mut().enumerate() {
                                if !p.is_completed && !p.is_active {
                                    p.is_active = true;
                                    target = Some((i, p.written, p.end_exclusive, p.is_blind));
                                    break;
                                }
                            }

                            // Dynamic splitting on half-open `[start, end_exclusive)` ranges.
                            if target.is_none() && dynamic_split && p_lock.len() < 32 {
                                let mut largest_rem = 0u64;
                                let mut candidate = None;
                                for (i, p) in p_lock.iter().enumerate() {
                                    if p.is_active && !p.is_completed && !p.is_blind {
                                        if let Some(rem) = p.remaining() {
                                            if rem > largest_rem && rem > min_part_size.saturating_mul(2) {
                                                largest_rem = rem;
                                                candidate = Some(i);
                                            }
                                        }
                                    }
                                }
                                if let Some(c_idx) = candidate {
                                    let orig_end = p_lock[c_idx].end_exclusive.unwrap();
                                    let safe_floor = p_lock[c_idx].written.max(p_lock[c_idx].in_flight_end);
                                    let mid = safe_floor + (orig_end - safe_floor) / 2;
                                    if mid > safe_floor && mid < orig_end {
                                        p_lock[c_idx].end_exclusive = Some(mid);
                                        let mut upper = RangedPart::bounded(mid, orig_end);
                                        upper.is_active = true;
                                        p_lock.push(upper);
                                        let new_idx = p_lock.len() - 1;
                                        target = Some((new_idx, mid, Some(orig_end), false));
                                    }
                                }
                            }
                        }

                        let (idx, mut offset, expected_end, is_blind) = match target {
                            Some(t) => t,
                            None => {
                                if !cancellable_sleep(Duration::from_millis(50), is_stopped).await {
                                    break;
                                }
                                let p_lock = p_arc.read().await;
                                if p_lock.iter().all(|p| p.is_completed) {
                                    break;
                                }
                                continue;
                            }
                        };

                        // Build request using the exact same shared policy as probe_source.
                        let mut builder = c
                            .get(&u)
                            .header(header::USER_AGENT, &policy_worker.user_agent)
                            .header(header::ACCEPT, "*/*")
                            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9,fa;q=0.8")
                            .header("sec-ch-ua", "\"Google Chrome\";v=\"131\", \"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\"")
                            .header("sec-ch-ua-mobile", "?0")
                            .header("sec-ch-ua-platform", "\"Windows\"")
                            .header("sec-fetch-dest", "empty")
                            .header("sec-fetch-mode", "cors")
                            .header("sec-fetch-site", "cross-site");

                        if let Some((ref user, ref pass)) = policy_worker.basic_auth {
                            builder = builder.basic_auth(user, pass.as_deref());
                        }

                        let sent_range = if !is_blind {
                            if let Some(end_ex) = expected_end {
                                if offset >= end_ex {
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_completed = true;
                                    p_lock[idx].is_active = false;
                                    continue;
                                }
                                let range_val = format!("bytes={}-{}", offset, end_ex - 1);
                                builder = builder.header(header::RANGE, range_val);
                                true
                            } else {
                                false
                            }
                        } else {
                            // Single-stream restartable download always starts from offset 0 without Range.
                            offset = 0;
                            {
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].written = 0;
                            }
                            {
                                let f_lock = f_arc.lock().await;
                                if let Err(e) = f_lock.set_len(0).await {
                                    *err_worker.lock().await = Some(format!("Disk Error: truncate failed: {e}"));
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_active = false;
                                    break;
                                }
                            }
                            false
                        };

                        let req = match builder.build() {
                            Ok(r) => r,
                            Err(e) => {
                                *err_worker.lock().await = Some(format!("Request build failed: {e}"));
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].is_active = false;
                                break;
                            }
                        };

                        let res = match c.execute(req).await {
                            Ok(r) => r,
                            Err(e) => {
                                let should_retry = record_part_failure(
                                    &p_arc,
                                    idx,
                                    retry_max,
                                    &err_worker,
                                    format!("Connection error on part {idx}: {e}"),
                                )
                                .await;
                                if should_retry {
                                    if !cancellable_sleep(Duration::from_secs(retry_delay), is_stopped).await {
                                        break;
                                    }
                                    continue;
                                }
                                break;
                            }
                        };

                        let status = res.status();

                        // Unexpected 200 OK when we asked for a byte range -> abort ranged workers and restart single-stream (C03a).
                        if sent_range && status == StatusCode::OK {
                            fallback_worker.store(true, Ordering::SeqCst);
                            run_worker.fetch_add(1, Ordering::SeqCst);
                            let mut p_lock = p_arc.write().await;
                            p_lock[idx].is_active = false;
                            break;
                        }

                        if status == StatusCode::RANGE_NOT_SATISFIABLE {
                            *err_worker.lock().await = Some("HTTP 416 Range Not Satisfiable".to_string());
                            let mut p_lock = p_arc.write().await;
                            p_lock[idx].is_active = false;
                            break;
                        }

                        if !status.is_success() {
                            let should_retry = record_part_failure(
                                &p_arc,
                                idx,
                                retry_max,
                                &err_worker,
                                format!("Server returned HTTP {status} on part {idx}"),
                            )
                            .await;
                            if should_retry {
                                // Lock is already released before sleeping (R02).
                                if !cancellable_sleep(Duration::from_secs(retry_delay), is_stopped).await {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }

                        // Validate ETag / Last-Modified consistency mid-transfer (R03).
                        if let Some(ref exp_etag) = expected_etag {
                            if let Some(resp_etag) = res.headers().get(header::ETAG).and_then(|v| v.to_str().ok()) {
                                if resp_etag != exp_etag {
                                    *err_worker.lock().await = Some(format!(
                                        "Source changed during transfer (ETag {exp_etag} -> {resp_etag})"
                                    ));
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_active = false;
                                    break;
                                }
                            }
                        } else if let Some(ref exp_lm) = expected_lm {
                            if let Some(resp_lm) = res.headers().get(header::LAST_MODIFIED).and_then(|v| v.to_str().ok()) {
                                if resp_lm != exp_lm {
                                    *err_worker.lock().await = Some(format!(
                                        "Source changed during transfer (Last-Modified {exp_lm} -> {resp_lm})"
                                    ));
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_active = false;
                                    break;
                                }
                            }
                        }

                        // Strict 206 Content-Range validation (C03b).
                        if sent_range {
                            if status != StatusCode::PARTIAL_CONTENT {
                                *err_worker.lock().await = Some(format!(
                                    "Expected HTTP 206 Partial Content for range, got {status}"
                                ));
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].is_active = false;
                                break;
                            }
                            let cr = res
                                .headers()
                                .get(header::CONTENT_RANGE)
                                .and_then(|v| v.to_str().ok())
                                .and_then(parse_content_range);
                            let Some(cr) = cr else {
                                *err_worker.lock().await = Some("Invalid or missing Content-Range header on HTTP 206".to_string());
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].is_active = false;
                                break;
                            };
                            if cr.start != offset {
                                *err_worker.lock().await = Some(format!(
                                    "Content-Range start mismatch: requested {offset}, got {}",
                                    cr.start
                                ));
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].is_active = false;
                                break;
                            }
                            if let (Some(exp_t), Some(got_t)) = (expected_total, cr.total) {
                                if exp_t != got_t {
                                    *err_worker.lock().await = Some(format!(
                                        "Content-Range total mismatch: expected {exp_t}, got {got_t}"
                                    ));
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_active = false;
                                    break;
                                }
                            }
                        }

                        let response_content_len = res
                            .headers()
                            .get(header::CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<u64>().ok());

                        let mut res = res;
                        let mut bytes_written_this_response = 0u64;
                        let mut stream_read_error: Option<String> = None;
                        let mut disk_io_error: Option<String> = None;
                        let mut reached_bound = false;

                        loop {
                            if is_stopped() {
                                break;
                            }
                            let chunk = match tokio::time::timeout(Duration::from_secs(30), res.chunk()).await {
                                Ok(Ok(Some(bytes))) => bytes,
                                Ok(Ok(None)) => break, // Clean EOF
                                Ok(Err(e)) => {
                                    stream_read_error = Some(format!("Stream read error on part {idx}: {e}"));
                                    break;
                                }
                                Err(_) => {
                                    stream_read_error = Some(format!("Read timeout on part {idx}"));
                                    break;
                                }
                            };

                            if is_stopped() {
                                break;
                            }

                            // Reserve the exact write slice under the part lock so dynamic splits never cross it.
                            let to_write_len = {
                                let mut p_lock = p_arc.write().await;
                                if let Some(end_ex) = p_lock[idx].end_exclusive {
                                    let rem = end_ex.saturating_sub(offset);
                                    if rem == 0 {
                                        break;
                                    }
                                    let len = (chunk.len() as u64).min(rem) as usize;
                                    p_lock[idx].in_flight_end = offset + len as u64;
                                    len
                                } else {
                                    p_lock[idx].in_flight_end = offset + chunk.len() as u64;
                                    chunk.len()
                                }
                            };

                            if to_write_len == 0 {
                                break;
                            }

                            // Pace BEFORE writing bytes so multi-worker bursts cannot overshoot the cap (NFR-003).
                            let active_job_lim = job_speed_worker.load(Ordering::SeqCst);
                            let any_cap_active = limiter_worker.effective_global_limit() > 0
                                || policy_worker.host_speed_limit > 0
                                || active_job_lim > 0;
                            let step_size = if any_cap_active { 4096usize } else { to_write_len };

                            let mut slice_pos = 0usize;
                            while slice_pos < to_write_len {
                                let slice_end = (slice_pos + step_size).min(to_write_len);
                                let slice_len = slice_end - slice_pos;

                                limiter_worker
                                    .throttle(
                                        job_id,
                                        &policy_worker.host,
                                        slice_len as u64,
                                        job_speed_worker.load(Ordering::SeqCst),
                                        is_stopped,
                                    )
                                    .await;

                                if is_stopped() {
                                    break;
                                }

                                {
                                    let mut f_lock = f_arc.lock().await;
                                    if is_stopped() {
                                        break;
                                    }
                                    if let Err(e) = f_lock.seek(SeekFrom::Start(offset)).await {
                                        disk_io_error = Some(format!("Seek failed: {e}"));
                                        break;
                                    }
                                    if let Err(e) = f_lock.write_all(&chunk[slice_pos..slice_end]).await {
                                        disk_io_error = Some(format!("Write failed: {e}"));
                                        break;
                                    }
                                }

                                offset += slice_len as u64;
                                bytes_written_this_response += slice_len as u64;
                                slice_pos = slice_end;

                                {
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].written = offset;
                                    p_lock[idx].in_flight_end = offset;
                                    p_lock[idx].failed_attempts = 0; // Reset retry count only after real payload bytes written (R02).
                                    if !is_blind {
                                        if let Some(end_ex) = p_lock[idx].end_exclusive {
                                            if offset >= end_ex {
                                                p_lock[idx].is_completed = true;
                                                reached_bound = true;
                                            }
                                        }
                                    }
                                }
                            }

                            if disk_io_error.is_some() || reached_bound || is_stopped() {
                                break;
                            }
                        }

                        if let Some(err) = disk_io_error {
                            *err_worker.lock().await = Some(format!("Disk Error: {err}"));
                            let mut p_lock = p_arc.write().await;
                            p_lock[idx].is_active = false;
                            break;
                        }

                        if is_stopped() {
                            let mut p_lock = p_arc.write().await;
                            p_lock[idx].is_active = false;
                            break;
                        }

                        if let Some(err) = stream_read_error {
                            let should_retry = record_part_failure(&p_arc, idx, retry_max, &err_worker, err).await;
                            if should_retry {
                                if !cancellable_sleep(Duration::from_secs(retry_delay), is_stopped).await {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }

                        // Stream reached clean EOF: verify exact completion rules.
                        if is_blind {
                            let exp_len = expected_end.or(response_content_len);
                            if let Some(exp) = exp_len {
                                if offset == exp {
                                    let mut p_lock = p_arc.write().await;
                                    p_lock[idx].is_completed = true;
                                    p_lock[idx].is_active = false;
                                    break;
                                } else {
                                    let should_retry = record_part_failure(
                                        &p_arc,
                                        idx,
                                        retry_max,
                                        &err_worker,
                                        format!("Truncated body: expected {exp} bytes, got {offset}"),
                                    )
                                    .await;
                                    if should_retry {
                                        if !cancellable_sleep(Duration::from_secs(retry_delay), is_stopped).await {
                                            break;
                                        }
                                        continue;
                                    }
                                    break;
                                }
                            } else {
                                // Unknown Content-Length single-stream completes on clean EOF (C04).
                                let mut p_lock = p_arc.write().await;
                                p_lock[idx].is_completed = true;
                                p_lock[idx].is_active = false;
                                break;
                            }
                        } else {
                            // Bounded range part: complete ONLY when `offset == end_exclusive` (C03b).
                            let (done, current_end) = {
                                let mut p_lock = p_arc.write().await;
                                let end_ex = p_lock[idx].end_exclusive.unwrap_or(offset);
                                if offset == end_ex {
                                    p_lock[idx].is_completed = true;
                                    p_lock[idx].is_active = false;
                                    (true, end_ex)
                                } else {
                                    (false, end_ex)
                                }
                            };
                            if done {
                                continue;
                            }
                            // Server ended the 206 body before `end_exclusive`: consume retry budget!
                            let should_retry = record_part_failure(
                                &p_arc,
                                idx,
                                retry_max,
                                &err_worker,
                                format!(
                                    "Short 206 response on part {idx}: stopped at {offset}, expected {current_end} (wrote {bytes_written_this_response} bytes)"
                                ),
                            )
                            .await;
                            if should_retry {
                                if !cancellable_sleep(Duration::from_secs(retry_delay), is_stopped).await {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }
                    }
                }));
            }

            for handle in handles {
                let _ = handle.await;
            }

            // Flush temp file to disk before inspecting outcome or persisting partial progress.
            let flush_res = {
                let mut f_lock = file.lock().await;
                match f_lock.flush().await {
                    Ok(()) => f_lock.sync_all().await,
                    Err(e) => Err(e),
                }
            };
            drop(file);

            // Handle automatic fallback from ranged multi-part to clean single-stream (C03a).
            if fallback_single_stream.load(Ordering::SeqCst) && attempt_mode == 0 && !self.is_paused.load(Ordering::SeqCst) {
                eprintln!(
                    "Server ignored Range with HTTP 200 for job {}; restarting clean single-stream from byte 0",
                    self.id
                );
                self.supports_concurrent = false;
                self.resume_mode = ResumeMode::Restart;
                self.parts.write().await.clear();
                self.is_fresh_start.store(true, Ordering::SeqCst);
                continue;
            }

            // Drop stale run results without touching state or files on disk.
            if self.run_id.load(Ordering::SeqCst) != my_run {
                return false;
            }

            if let Some(err) = transfer_error.lock().await.take() {
                *self.state.write().await = JobState::Failed;
                *self.status_text.write().await = format!("Failed: {err}");
                self.is_paused.store(true, Ordering::SeqCst);
                return false;
            }

            if let Err(e) = flush_res {
                *self.state.write().await = JobState::Failed;
                *self.status_text.write().await = format!("Disk Error: Flush failed: {e}");
                self.is_paused.store(true, Ordering::SeqCst);
                return false;
            }

            let coverage = {
                let parts = self.parts.read().await;
                verify_complete_coverage(&parts, self.total_size)
            };

            match coverage {
                Ok(expected_len) => {
                    // Verify on-disk temp file length matches exact covered byte count before commit.
                    match tokio::fs::metadata(&temp_path).await {
                        Ok(meta) if meta.len() == expected_len => {}
                        Ok(meta) => {
                            *self.state.write().await = JobState::Failed;
                            *self.status_text.write().await = format!(
                                "Integrity Error: temp file size {} != expected {}",
                                meta.len(),
                                expected_len
                            );
                            self.is_paused.store(true, Ordering::SeqCst);
                            return false;
                        }
                        Err(e) => {
                            *self.state.write().await = JobState::Failed;
                            *self.status_text.write().await = format!("Disk Error: {e}");
                            self.is_paused.store(true, Ordering::SeqCst);
                            return false;
                        }
                    }

                    eprintln!("Download {} [{}] finished. Renaming from temp to final...", self.id, self.file_name);
                    match saver
                        .commit_file_for_job(self.id, &self.file_name, self.last_modified.as_deref())
                        .await
                    {
                        Ok(()) => {
                            *self.state.write().await = JobState::Completed;
                            if defer_completed_text {
                                *self.status_text.write().await = "Finalizing...".to_string();
                                return true;
                            }
                            *self.status_text.write().await = "Completed".to_string();
                            return true;
                        }
                        Err(e) => {
                            *self.state.write().await = JobState::Failed;
                            *self.status_text.write().await = format!("Commit Error: {e}");
                            self.is_paused.store(true, Ordering::SeqCst);
                            return false;
                        }
                    }
                }
                Err(_) if self.is_paused.load(Ordering::SeqCst) => {
                    if !self.state().await.is_terminal() {
                        *self.state.write().await = JobState::Paused;
                        *self.status_text.write().await = "Paused".to_string();
                    }
                    return false;
                }
                Err(msg) => {
                    if !self.state().await.is_terminal() {
                        *self.state.write().await = JobState::Failed;
                        *self.status_text.write().await = format!("Failed: {msg}");
                        self.is_paused.store(true, Ordering::SeqCst);
                    }
                    return false;
                }
            }
        }

        false
    }

    pub async fn cancel(&mut self) {
        if self.state().await == JobState::Completed {
            return;
        }
        self.run_id.fetch_add(1, Ordering::SeqCst);
        self.is_paused.store(true, Ordering::SeqCst);
        *self.state.write().await = JobState::Canceled;
        *self.status_text.write().await = "Cancelled".to_string();
        if self.engine_settings.delete_file_on_cancel {
            let saver = TransactionalFileSaver::new(std::path::PathBuf::from(&self.save_path));
            let _ = saver.delete_temp_file_for_job(self.id, &self.file_name).await;
        }
    }

    pub async fn pause(&mut self) {
        if self.state().await.is_terminal() {
            return;
        }
        self.run_id.fetch_add(1, Ordering::SeqCst);
        self.is_paused.store(true, Ordering::SeqCst);
        *self.state.write().await = JobState::Paused;
        *self.status_text.write().await = "Paused".to_string();
    }

    pub async fn resume(&mut self) {
        if self.state().await.is_terminal() {
            return;
        }
        if !self.is_paused.load(Ordering::SeqCst) {
            return;
        }
        self.is_paused.store(false, Ordering::SeqCst);
        *self.state.write().await = JobState::Starting;
        *self.status_text.write().await = "Resuming...".to_string();

        let mut job_clone = self.clone();
        tokio::spawn(async move {
            job_clone.boot().await;
        });
    }

    pub async fn get_status(&self) -> super::JobStatus {
        let parts = self.parts.read().await;
        let mut downloaded = 0u64;
        let mut chunks = Vec::with_capacity(parts.len());
        for p in parts.iter() {
            let part_done = p.written.saturating_sub(p.start);
            downloaded = downloaded.saturating_add(part_done);
            let inclusive_end = p
                .end_exclusive
                .map(|e| e.saturating_sub(1).max(p.start))
                .unwrap_or(p.written);
            chunks.push(super::ChunkStatus {
                start: p.start,
                end: inclusive_end,
                downloaded: part_done,
            });
        }
        let status_text = self.status_text.read().await.clone();

        super::JobStatus {
            id: self.id,
            url: self.url.clone(),
            file_name: self.file_name.clone(),
            save_path: self.save_path.clone(),
            queue: self.queue_name.read().await.clone(),
            total_size: self.total_size,
            downloaded,
            status_text,
            chunks,
        }
    }
}

async fn record_part_failure(
    parts: &Arc<RwLock<Vec<RangedPart>>>,
    idx: usize,
    retry_max: u32,
    err_slot: &Arc<Mutex<Option<String>>>,
    reason: String,
) -> bool {
    let attempts = {
        let mut p_lock = parts.write().await;
        p_lock[idx].is_active = false;
        p_lock[idx].failed_attempts = p_lock[idx].failed_attempts.saturating_add(1);
        p_lock[idx].failed_attempts
    };

    if attempts <= retry_max {
        true
    } else {
        let mut err_guard = err_slot.lock().await;
        if err_guard.is_none() {
            *err_guard = Some(reason);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_invalid_content_range() {
        assert_eq!(
            parse_content_range("bytes 0-32767/65536"),
            Some(ContentRangeHeader {
                start: 0,
                end_inclusive: 32767,
                total: Some(65536),
            })
        );
        assert_eq!(
            parse_content_range("bytes 10-20/*"),
            Some(ContentRangeHeader {
                start: 10,
                end_inclusive: 20,
                total: None,
            })
        );
        assert_eq!(parse_content_range("bytes 20-10/100"), None);
        assert_eq!(parse_content_range("bytes 0-100/100"), None);
        assert_eq!(parse_content_range("items 0-10/100"), None);
    }

    #[test]
    fn coverage_check_detects_gap_and_accepts_exact_half_open_parts() {
        let mut a = RangedPart::bounded(0, 32768);
        let mut b = RangedPart::bounded(32768, 65536);
        a.written = 32768;
        a.is_completed = true;
        b.written = 65535; // 1 byte short!
        b.is_completed = true;
        assert!(verify_complete_coverage(&[a.clone(), b.clone()], Some(65536)).is_err());

        b.written = 65536;
        assert_eq!(verify_complete_coverage(&[a, b], Some(65536)), Ok(65536));
    }
}
