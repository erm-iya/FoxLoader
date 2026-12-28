//! Segmented VOD media stream downloader for HLS (.m3u8) and DASH (.mpd) (E12 / FEAT-010).
//! Downloads media segments through the shared network client and BandwidthLimiter with
//! resumable segment staging, DRM/live rejection, and honest ffmpeg/concat muxing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;

use crate::bandwidth::BandwidthLimiter;
use crate::job::{ChunkStatus, JobState, JobStatus};
use crate::network::{build_http_client_async, extract_host, resolve_transfer_policy};
use crate::settings::{DownloadEngineSettings, NetworkSettings, PerHostSetting};
use crate::storage::TransactionalFileSaver;

pub fn is_segmented_stream_url(raw_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    let path = parsed.path().to_ascii_lowercase();
    path.ends_with(".m3u8") || path.ends_with(".mpd")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamKind {
    Hls,
    Dash,
}

#[derive(Debug, Clone)]
pub struct ParsedStreamPlan {
    pub kind: StreamKind,
    pub init_segment: Option<String>,
    pub audio_init_segment: Option<String>,
    pub segments: Vec<String>,
    pub separate_audio_segments: Vec<String>,
    pub total_duration_secs: f64,
    pub output_extension: String,
}

pub fn parse_hls_master_best_variant(base_url: &str, body: &str) -> Option<String> {
    let base = reqwest::Url::parse(base_url).ok()?;
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let mut best_bw: u64 = 0;
    let mut best_uri: Option<String> = None;

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let mut bw = 0u64;
            for part in line["#EXT-X-STREAM-INF:".len()..].split(',') {
                if let Some(val) = part.trim().strip_prefix("BANDWIDTH=") {
                    bw = val.trim().parse::<u64>().unwrap_or(0);
                }
            }
            if let Some(next_uri) = lines.iter().skip(i + 1).find(|l| !l.is_empty() && !l.starts_with('#')) {
                if let Ok(resolved) = base.join(next_uri) {
                    if best_uri.is_none() || bw > best_bw {
                        best_bw = bw;
                        best_uri = Some(resolved.to_string());
                    }
                }
            }
        }
        i += 1;
    }

    best_uri
}

pub fn parse_hls_media_playlist(base_url: &str, body: &str) -> Result<ParsedStreamPlan, String> {
    let base = reqwest::Url::parse(base_url).map_err(|e| format!("Invalid HLS URL: {e}"))?;
    let mut has_endlist = false;
    let mut duration_sum = 0.0f64;
    let mut segments = Vec::new();
    let mut init_segment = None;

    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-KEY:") {
            let upper = line.to_ascii_uppercase();
            if !upper.contains("METHOD=NONE") {
                return Err("Unsupported: DRM or encrypted HLS streams are not supported".to_string());
            }
        } else if line.starts_with("#EXT-X-MAP:") {
            if let Some(uri_part) = extract_quoted_attr(line, "URI") {
                if let Ok(resolved) = base.join(&uri_part) {
                    init_segment = Some(resolved.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let num = rest.split(',').next().unwrap_or("0").trim();
            if let Ok(secs) = num.parse::<f64>() {
                duration_sum += secs;
            }
        } else if line == "#EXT-X-ENDLIST" {
            has_endlist = true;
        } else if !line.starts_with('#') {
            let resolved = base
                .join(line)
                .map_err(|e| format!("Invalid HLS segment URL '{line}': {e}"))?;
            segments.push(resolved.to_string());
        }
    }

    if !has_endlist {
        return Err("Unsupported: Live HLS streams without #EXT-X-ENDLIST are out of scope".to_string());
    }
    if segments.is_empty() {
        return Err("HLS playlist contains zero media segments".to_string());
    }

    let output_ext = if init_segment.is_some()
        || segments[0].to_ascii_lowercase().contains(".m4s")
        || segments[0].to_ascii_lowercase().contains(".mp4")
    {
        "mp4".to_string()
    } else {
        "ts".to_string()
    };

    Ok(ParsedStreamPlan {
        kind: StreamKind::Hls,
        init_segment,
        audio_init_segment: None,
        segments,
        separate_audio_segments: Vec::new(),
        total_duration_secs: duration_sum,
        output_extension: output_ext,
    })
}

pub fn parse_dash_mpd(base_url: &str, body: &str) -> Result<ParsedStreamPlan, String> {
    let base = reqwest::Url::parse(base_url).map_err(|e| format!("Invalid DASH URL: {e}"))?;
    let lower = body.to_ascii_lowercase();

    if lower.contains("type=\"dynamic\"") || lower.contains("type='dynamic'") {
        return Err("Unsupported: Live dynamic DASH streams are out of scope".to_string());
    }
    if lower.contains("<contentprotection") {
        return Err("Unsupported: DRM-protected DASH streams are not supported".to_string());
    }

    let mut video_segments = Vec::new();
    let mut audio_segments = Vec::new();
    let mut init_segment: Option<String> = None;
    let mut audio_init_segment: Option<String> = None;

    // Extract BaseURL if present at MPD level.
    let effective_base = extract_xml_tag_inner(body, "BaseURL")
        .and_then(|u| base.join(u.trim()).ok())
        .unwrap_or(base);

    // Split by AdaptationSet blocks to keep video and separate audio tracks distinct.
    let sets = split_xml_blocks(body, "AdaptationSet");
    let blocks = if sets.is_empty() {
        vec![body.to_string()]
    } else {
        sets
    };

    for block in blocks {
        let block_lower = block.to_ascii_lowercase();
        let is_audio = block_lower.contains("contenttype=\"audio\"")
            || block_lower.contains("mimetype=\"audio/");

        let mut segs = Vec::new();
        // Parse <Initialization sourceURL="..."/> for both video and separate audio tracks.
        if let Some(init_url) = extract_xml_attr(&block, "Initialization", "sourceURL") {
            if let Ok(resolved) = effective_base.join(&init_url) {
                if is_audio {
                    if audio_init_segment.is_none() {
                        audio_init_segment = Some(resolved.to_string());
                    }
                } else if init_segment.is_none() {
                    init_segment = Some(resolved.to_string());
                }
            }
        }
        // Parse <SegmentURL media="..."/>
        for media_val in extract_all_xml_attrs(&block, "SegmentURL", "media") {
            if let Ok(resolved) = effective_base.join(&media_val) {
                segs.push(resolved.to_string());
            }
        }

        if is_audio {
            if audio_segments.is_empty() {
                audio_segments = segs;
            }
        } else if video_segments.is_empty() {
            video_segments = segs;
        }
    }

    if video_segments.is_empty() && !audio_segments.is_empty() {
        video_segments = std::mem::take(&mut audio_segments);
        if init_segment.is_none() {
            init_segment = audio_init_segment.take();
        }
    }

    if video_segments.is_empty() {
        return Err("DASH manifest contains no supported SegmentURL entries".to_string());
    }

    let output_ext = if init_segment.is_some()
        || video_segments[0].to_ascii_lowercase().contains(".m4s")
        || video_segments[0].to_ascii_lowercase().contains(".mp4")
    {
        "mp4".to_string()
    } else {
        "ts".to_string()
    };

    Ok(ParsedStreamPlan {
        kind: StreamKind::Dash,
        init_segment,
        audio_init_segment,
        segments: video_segments,
        separate_audio_segments: audio_segments,
        total_duration_secs: 0.0,
        output_extension: output_ext,
    })
}

fn extract_quoted_attr(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let end = line[start..].find('"')?;
    Some(line[start..start + end].to_string())
}

fn extract_xml_tag_inner(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].to_string())
}

fn split_xml_blocks(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = xml[cursor..].find(&open) {
        let start = cursor + rel_start;
        if let Some(rel_end) = xml[start..].find(&close) {
            let end = start + rel_end + close.len();
            out.push(xml[start..end].to_string());
            cursor = end;
        } else {
            break;
        }
    }
    out
}

fn extract_xml_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    extract_all_xml_attrs(xml, tag, attr).into_iter().next()
}

fn extract_all_xml_attrs(xml: &str, tag: &str, attr: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let attr_dq = format!("{attr}=\"");
    let attr_sq = format!("{attr}='");
    let mut results = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel_start) = xml[cursor..].find(&open) {
        let start = cursor + rel_start;
        let Some(tag_end_rel) = xml[start..].find('>') else {
            break;
        };
        let tag_slice = &xml[start..start + tag_end_rel + 1];
        if let Some(pos) = tag_slice.find(&attr_dq) {
            let val_start = pos + attr_dq.len();
            if let Some(val_end) = tag_slice[val_start..].find('"') {
                results.push(tag_slice[val_start..val_start + val_end].to_string());
            }
        } else if let Some(pos) = tag_slice.find(&attr_sq) {
            let val_start = pos + attr_sq.len();
            if let Some(val_end) = tag_slice[val_start..].find('\'') {
                results.push(tag_slice[val_start..val_start + val_end].to_string());
            }
        }
        cursor = start + tag_end_rel + 1;
    }

    results
}

fn find_ffmpeg_exe() -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in ["ffmpeg.exe", "ffmpeg"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let winget_link = PathBuf::from(&local)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("ffmpeg.exe");
        if winget_link.is_file() {
            return Some(winget_link);
        }
    }
    None
}

#[derive(Clone)]
pub struct MediaStreamJob {
    pub id: u64,
    pub url: String,
    pub file_name: String,
    pub save_path: String,
    pub queue_name: Arc<RwLock<String>>,
    pub total_size: Option<u64>,
    pub downloaded: Arc<RwLock<u64>>,
    pub segments_total: Arc<RwLock<usize>>,
    pub segments_done: Arc<RwLock<usize>>,
    pub state: Arc<RwLock<JobState>>,
    pub status_text: Arc<RwLock<String>>,
    pub is_paused: Arc<AtomicBool>,
    pub run_id: Arc<AtomicU64>,
    pub deferred: Arc<AtomicBool>,
    pub manual_pause: Arc<AtomicBool>,
    pub job_speed_limit: Arc<AtomicU64>,
    pub engine_settings: DownloadEngineSettings,
    pub network_config: NetworkSettings,
    pub per_host_settings: Vec<PerHostSetting>,
    pub bandwidth_limiter: BandwidthLimiter,
}

impl MediaStreamJob {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        url: String,
        file_name: String,
        save_path: String,
        queue_name: String,
        engine_settings: DownloadEngineSettings,
        network_config: NetworkSettings,
        per_host_settings: Vec<PerHostSetting>,
        bandwidth_limiter: BandwidthLimiter,
    ) -> Self {
        Self {
            id,
            url,
            file_name,
            save_path,
            queue_name: Arc::new(RwLock::new(queue_name)),
            total_size: None,
            downloaded: Arc::new(RwLock::new(0)),
            segments_total: Arc::new(RwLock::new(0)),
            segments_done: Arc::new(RwLock::new(0)),
            state: Arc::new(RwLock::new(JobState::Queued)),
            status_text: Arc::new(RwLock::new("Starting stream...".to_string())),
            is_paused: Arc::new(AtomicBool::new(false)),
            run_id: Arc::new(AtomicU64::new(0)),
            deferred: Arc::new(AtomicBool::new(false)),
            manual_pause: Arc::new(AtomicBool::new(false)),
            job_speed_limit: Arc::new(AtomicU64::new(0)),
            engine_settings,
            network_config,
            per_host_settings,
            bandwidth_limiter,
        }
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

    pub async fn state(&self) -> JobState {
        *self.state.read().await
    }

    pub fn staging_dir(&self) -> PathBuf {
        PathBuf::from(&self.save_path).join(format!(".foxloader-stream-{}", self.id))
    }

    pub async fn boot_for_manager(&mut self) -> bool {
        let my_run = self.run_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.is_paused.store(false, Ordering::SeqCst);
        *self.state.write().await = JobState::Downloading;
        *self.status_text.write().await = "Fetching stream manifest...".to_string();

        match self.execute_stream(my_run).await {
            Ok(true) => true,
            Ok(false) => false,
            Err(err) => {
                if self.run_id.load(Ordering::SeqCst) == my_run
                    && !self.is_paused.load(Ordering::SeqCst)
                {
                    *self.state.write().await = JobState::Failed;
                    *self.status_text.write().await = format!("Failed: {err}");
                    self.is_paused.store(true, Ordering::SeqCst);
                }
                false
            }
        }
    }

    async fn execute_stream(&mut self, my_run: u64) -> Result<bool, String> {
        let host = extract_host(&self.url);
        let policy = resolve_transfer_policy(&self.url, &self.engine_settings, &self.per_host_settings);
        let resolved = build_http_client_async(&self.url, &self.engine_settings, &self.network_config, &policy)
            .await
            .map_err(|e| format!("Network client error: {e}"))?;
        let client = resolved.client;
        let _bridge_guard = resolved.bridge;

        let resp = client
            .get(&self.url)
            .send()
            .await
            .map_err(|e| format!("Manifest fetch failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Manifest HTTP {}", resp.status().as_u16()));
        }
        let manifest_text = resp
            .text()
            .await
            .map_err(|e| format!("Failed reading manifest: {e}"))?;

        let lower_url = self.url.to_ascii_lowercase();
        let plan = if lower_url.contains(".mpd") {
            parse_dash_mpd(&self.url, &manifest_text)?
        } else if manifest_text.contains("#EXT-X-STREAM-INF:") {
            let variant_url = parse_hls_master_best_variant(&self.url, &manifest_text)
                .ok_or_else(|| "Master HLS playlist had no usable variant".to_string())?;
            let v_resp = client
                .get(&variant_url)
                .send()
                .await
                .map_err(|e| format!("Variant fetch failed: {e}"))?;
            if !v_resp.status().is_success() {
                return Err(format!("Variant HTTP {}", v_resp.status().as_u16()));
            }
            let v_text = v_resp
                .text()
                .await
                .map_err(|e| format!("Failed reading variant playlist: {e}"))?;
            parse_hls_media_playlist(&variant_url, &v_text)?
        } else {
            parse_hls_media_playlist(&self.url, &manifest_text)?
        };

        let staging = self.staging_dir();
        tokio::fs::create_dir_all(&staging)
            .await
            .map_err(|e| format!("Could not create stream staging directory: {e}"))?;

        let mut all_video_urls = Vec::new();
        if let Some(init) = &plan.init_segment {
            all_video_urls.push(init.clone());
        }
        all_video_urls.extend(plan.segments.iter().cloned());

        let mut all_audio_urls = Vec::new();
        if !plan.separate_audio_segments.is_empty() {
            if let Some(a_init) = &plan.audio_init_segment {
                all_audio_urls.push(a_init.clone());
            }
            all_audio_urls.extend(plan.separate_audio_segments.iter().cloned());
        }

        let total_segs = all_video_urls.len() + all_audio_urls.len();
        *self.segments_total.write().await = total_segs;

        let mut done_count = 0usize;
        let mut total_bytes = 0u64;
        let mut video_files = Vec::with_capacity(all_video_urls.len());

        for (idx, seg_url) in all_video_urls.iter().enumerate() {
            if self.is_cancelled_or_paused(my_run) {
                return Ok(false);
            }
            let seg_path = staging.join(format!("v-{idx:06}.seg"));
            let sz = self
                .download_segment(&client, &host, seg_url, &seg_path, my_run)
                .await?;
            if self.is_cancelled_or_paused(my_run) {
                return Ok(false);
            }
            video_files.push(seg_path);
            done_count += 1;
            total_bytes += sz;
            *self.segments_done.write().await = done_count;
            *self.downloaded.write().await = total_bytes;
            *self.status_text.write().await = format!("Downloading stream ({done_count}/{total_segs})");
        }

        let mut audio_files = Vec::with_capacity(all_audio_urls.len());
        for (idx, seg_url) in all_audio_urls.iter().enumerate() {
            if self.is_cancelled_or_paused(my_run) {
                return Ok(false);
            }
            let seg_path = staging.join(format!("a-{idx:06}.seg"));
            let sz = self
                .download_segment(&client, &host, seg_url, &seg_path, my_run)
                .await?;
            if self.is_cancelled_or_paused(my_run) {
                return Ok(false);
            }
            audio_files.push(seg_path);
            done_count += 1;
            total_bytes += sz;
            *self.segments_done.write().await = done_count;
            *self.downloaded.write().await = total_bytes;
            *self.status_text.write().await = format!("Downloading stream ({done_count}/{total_segs})");
        }

        *self.status_text.write().await = "Finalizing stream...".to_string();

        // Ensure output filename carries the media container extension instead of .m3u8/.mpd.
        let final_name = normalize_stream_filename(&self.file_name, &plan.output_extension);
        self.file_name = final_name.clone();
        let final_path = PathBuf::from(&self.save_path).join(&final_name);
        let temp_out = PathBuf::from(&self.save_path).join(format!("{final_name}.{}.ermiya", self.id));

        if !audio_files.is_empty() {
            let Some(ffmpeg) = find_ffmpeg_exe() else {
                return Err("Muxing separate DASH video and audio tracks requires ffmpeg on PATH".to_string());
            };
            let track_ext = if plan.output_extension == "ts" { "ts" } else { "mp4" };
            let v_concat = staging.join(format!("video_combined.{track_ext}"));
            let a_concat = staging.join(format!("audio_combined.{track_ext}"));
            let muxed_staging = staging.join(format!("muxed.{}", plan.output_extension));
            concat_files(&video_files, &v_concat).await?;
            concat_files(&audio_files, &a_concat).await?;
            let output = tokio::process::Command::new(ffmpeg)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&v_concat)
                .arg("-i")
                .arg(&a_concat)
                .args(["-c", "copy", "-movflags", "+faststart"])
                .arg(&muxed_staging)
                .output()
                .await
                .map_err(|e| format!("Failed spawning ffmpeg: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(format!(
                    "ffmpeg mux exited with code {:?}: {}",
                    output.status.code(),
                    stderr
                ));
            }
            tokio::fs::rename(&muxed_staging, &temp_out)
                .await
                .map_err(|e| format!("Could not move muxed stream to temp output: {e}"))?;
        } else {
            // Single-track HLS/DASH segments concatenate cleanly without duplicating or dropping data.
            concat_files(&video_files, &temp_out).await?;
        }

        let meta = tokio::fs::metadata(&temp_out)
            .await
            .map_err(|e| format!("Output verification failed: {e}"))?;
        if meta.len() == 0 {
            return Err("Combined stream output is empty (0 bytes)".to_string());
        }

        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("Could not create save directory: {e}"))?;
        }
        tokio::fs::rename(&temp_out, &final_path)
            .await
            .map_err(|e| format!("Could not finalize output file: {e}"))?;

        let _ = tokio::fs::remove_dir_all(&staging).await;
        self.total_size = Some(meta.len());
        *self.downloaded.write().await = meta.len();
        *self.state.write().await = JobState::Completed;
        Ok(true)
    }

    async fn download_segment(
        &self,
        client: &reqwest::Client,
        host: &str,
        seg_url: &str,
        seg_path: &Path,
        my_run: u64,
    ) -> Result<u64, String> {
        let done_marker = PathBuf::from(format!("{}.done", seg_path.display()));
        if done_marker.is_file() && seg_path.is_file() {
            if let Ok(meta) = tokio::fs::metadata(seg_path).await {
                if meta.len() > 0 {
                    return Ok(meta.len());
                }
            }
        }

        let mut resp = client
            .get(seg_url)
            .send()
            .await
            .map_err(|e| format!("Segment request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Segment HTTP {}", resp.status().as_u16()));
        }

        let part_tmp = PathBuf::from(format!("{}.tmp", seg_path.display()));
        let mut file = tokio::fs::File::create(&part_tmp)
            .await
            .map_err(|e| format!("Could not create segment file: {e}"))?;
        let mut written = 0u64;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("Segment read error: {e}"))?
        {
            if self.is_cancelled_or_paused(my_run) {
                drop(file);
                let _ = tokio::fs::remove_file(&part_tmp).await;
                return Ok(0);
            }
            let job_lim = self.job_speed_limit.load(Ordering::SeqCst);
            self.bandwidth_limiter
                .throttle(self.id, host, chunk.len() as u64, job_lim, || self.is_cancelled_or_paused(my_run))
                .await;
            if self.is_cancelled_or_paused(my_run) {
                drop(file);
                let _ = tokio::fs::remove_file(&part_tmp).await;
                return Ok(0);
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("Segment write error: {e}"))?;
            written += chunk.len() as u64;
        }
        file.flush()
            .await
            .map_err(|e| format!("Segment flush error: {e}"))?;
        drop(file);

        if written == 0 {
            let _ = tokio::fs::remove_file(&part_tmp).await;
            return Err("Segment returned 0 bytes".to_string());
        }

        tokio::fs::rename(&part_tmp, seg_path)
            .await
            .map_err(|e| format!("Segment commit error: {e}"))?;
        tokio::fs::write(&done_marker, written.to_string())
            .await
            .map_err(|e| format!("Segment marker error: {e}"))?;
        Ok(written)
    }

    fn is_cancelled_or_paused(&self, my_run: u64) -> bool {
        self.is_paused.load(Ordering::SeqCst) || self.run_id.load(Ordering::SeqCst) != my_run
    }

    pub async fn get_status(&self) -> JobStatus {
        let downloaded = *self.downloaded.read().await;
        let status = self.status_text.read().await.clone();
        let seg_tot = *self.segments_total.read().await;
        let seg_done = *self.segments_done.read().await;
        let chunks = if seg_tot > 0 {
            vec![ChunkStatus {
                start: 0,
                end: seg_tot as u64,
                downloaded: seg_done as u64,
            }]
        } else {
            Vec::new()
        };

        JobStatus {
            id: self.id,
            url: self.url.clone(),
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
        if self.state().await.is_terminal() {
            return;
        }
        self.run_id.fetch_add(1, Ordering::SeqCst);
        self.is_paused.store(true, Ordering::SeqCst);
        *self.state.write().await = JobState::Paused;
        *self.status_text.write().await = "Paused".to_string();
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
            let _ = tokio::fs::remove_dir_all(self.staging_dir()).await;
        }
    }
}

async fn concat_files(inputs: &[PathBuf], output: &Path) -> Result<(), String> {
    let mut out = tokio::fs::File::create(output)
        .await
        .map_err(|e| format!("Could not create combined stream file: {e}"))?;
    for path in inputs {
        let mut src = tokio::fs::File::open(path)
            .await
            .map_err(|e| format!("Could not read segment {}: {e}", path.display()))?;
        tokio::io::copy(&mut src, &mut out)
            .await
            .map_err(|e| format!("Could not copy segment {}: {e}", path.display()))?;
    }
    out.flush()
        .await
        .map_err(|e| format!("Could not flush combined stream: {e}"))?;
    Ok(())
}

fn normalize_stream_filename(raw: &str, ext: &str) -> String {
    let sanitized = TransactionalFileSaver::sanitize_filename(raw);
    let lower = sanitized.to_ascii_lowercase();
    let stem = if lower.ends_with(".m3u8") {
        &sanitized[..sanitized.len() - 5]
    } else if lower.ends_with(".mpd") {
        &sanitized[..sanitized.len() - 4]
    } else if lower.ends_with(&format!(".{ext}")) {
        return sanitized;
    } else {
        sanitized.as_str()
    };
    let clean_stem = if stem.is_empty() { "stream" } else { stem };
    format!("{clean_stem}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_master_selects_highest_bandwidth_and_rejects_drm_or_live() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2400000\nhigh/index.m3u8\n";
        let best = parse_hls_master_best_variant("http://127.0.0.1:8080/live/master.m3u8", master).unwrap();
        assert_eq!(best, "http://127.0.0.1:8080/live/high/index.m3u8");

        let live = "#EXTM3U\n#EXTINF:2.0,\nseg1.ts\n";
        assert!(parse_hls_media_playlist("http://127.0.0.1:8080/high/index.m3u8", live).is_err());

        let drm = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXTINF:2.0,\nseg1.ts\n#EXT-X-ENDLIST\n";
        assert!(parse_hls_media_playlist("http://127.0.0.1:8080/high/index.m3u8", drm).is_err());

        let vod = "#EXTM3U\n#EXTINF:2.5,\nseg1.ts\n#EXTINF:2.5,\nseg2.ts\n#EXT-X-ENDLIST\n";
        let plan = parse_hls_media_playlist("http://127.0.0.1:8080/high/index.m3u8", vod).unwrap();
        assert_eq!(plan.segments.len(), 2);
        assert_eq!(plan.output_extension, "ts");
        assert!((plan.total_duration_secs - 5.0).abs() < 0.01);
    }

    #[test]
    fn dash_mpd_parses_vod_and_rejects_drm_or_dynamic() {
        let mpd = r#"<MPD type="static"><Period><AdaptationSet mimeType="video/mp4"><Representation><SegmentList><Initialization sourceURL="init.mp4"/><SegmentURL media="s1.m4s"/><SegmentURL media="s2.m4s"/></SegmentList></Representation></AdaptationSet></Period></MPD>"#;
        let plan = parse_dash_mpd("http://127.0.0.1:8080/dash/stream.mpd", mpd).unwrap();
        assert_eq!(plan.init_segment.as_deref(), Some("http://127.0.0.1:8080/dash/init.mp4"));
        assert_eq!(plan.segments.len(), 2);
        assert_eq!(plan.output_extension, "mp4");

        let drm_mpd = r#"<MPD type="static"><Period><AdaptationSet><ContentProtection schemeIdUri="urn:uuid:edef8ba9"/></AdaptationSet></Period></MPD>"#;
        assert!(parse_dash_mpd("http://127.0.0.1:8080/dash/stream.mpd", drm_mpd).is_err());

        let live_mpd = r#"<MPD type="dynamic"></MPD>"#;
        assert!(parse_dash_mpd("http://127.0.0.1:8080/dash/stream.mpd", live_mpd).is_err());
    }
}
