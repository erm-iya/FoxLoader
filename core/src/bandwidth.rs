//! Monotonic shared bandwidth limiter supporting live global, per-host, and per-job caps.

use crate::settings::{PerHostSetting, SpeedLimiterSettings};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use tokio::time::{Duration, Instant};

struct BucketState {
    next_available: Instant,
}

impl BucketState {
    fn new() -> Self {
        Self {
            next_available: Instant::now(),
        }
    }

    fn reserve(&mut self, bytes: u64, limit_bps: u64) -> Duration {
        if limit_bps == 0 || bytes == 0 {
            return Duration::ZERO;
        }
        let now = Instant::now();
        // Keep burst window tight (<= 20ms) so multi-worker transfers never overshoot the cap.
        let min_base = now.checked_sub(Duration::from_millis(20)).unwrap_or(now);
        if self.next_available < min_base {
            self.next_available = min_base;
        }
        let nanos = ((bytes as u128) * 1_000_000_000u128) / (limit_bps as u128);
        let cost = Duration::from_nanos(nanos.min(u64::MAX as u128) as u64);
        self.next_available += cost;
        self.next_available.saturating_duration_since(now)
    }
}

#[derive(Clone)]
pub struct BandwidthLimiter {
    global_enabled: Arc<AtomicBool>,
    global_limit_bps: Arc<AtomicU64>,
    global_bucket: Arc<Mutex<BucketState>>,
    host_limits: Arc<RwLock<HashMap<String, u64>>>,
    host_buckets: Arc<RwLock<HashMap<String, Arc<Mutex<BucketState>>>>>,
    job_buckets: Arc<RwLock<HashMap<u64, Arc<Mutex<BucketState>>>>>,
}

impl BandwidthLimiter {
    pub fn new(speed: &SpeedLimiterSettings, per_host: &[PerHostSetting]) -> Self {
        let mut hosts = HashMap::new();
        for entry in per_host {
            if let Some(lim) = entry.speed_limit {
                if lim > 0 {
                    hosts.insert(entry.host.trim().to_ascii_lowercase(), lim);
                }
            }
        }
        Self {
            global_enabled: Arc::new(AtomicBool::new(speed.enabled)),
            global_limit_bps: Arc::new(AtomicU64::new(speed.global_speed_limit)),
            global_bucket: Arc::new(Mutex::new(BucketState::new())),
            host_limits: Arc::new(RwLock::new(hosts)),
            host_buckets: Arc::new(RwLock::new(HashMap::new())),
            job_buckets: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Applies updated global and per-host speed caps immediately to all active transfers.
    pub async fn update_settings(&self, speed: &SpeedLimiterSettings, per_host: &[PerHostSetting]) {
        self.global_enabled.store(speed.enabled, Ordering::SeqCst);
        self.global_limit_bps
            .store(speed.global_speed_limit, Ordering::SeqCst);

        let mut hosts = self.host_limits.write().await;
        hosts.clear();
        for entry in per_host {
            if let Some(lim) = entry.speed_limit {
                if lim > 0 {
                    hosts.insert(entry.host.trim().to_ascii_lowercase(), lim);
                }
            }
        }
    }

    pub fn effective_global_limit(&self) -> u64 {
        if self.global_enabled.load(Ordering::SeqCst) {
            self.global_limit_bps.load(Ordering::SeqCst)
        } else {
            0
        }
    }

    pub async fn effective_host_limit(&self, host: &str) -> u64 {
        let key = host.trim().to_ascii_lowercase();
        *self.host_limits.read().await.get(&key).unwrap_or(&0)
    }

    async fn get_host_bucket(&self, host: &str) -> Arc<Mutex<BucketState>> {
        let key = host.trim().to_ascii_lowercase();
        if let Some(existing) = self.host_buckets.read().await.get(&key) {
            return existing.clone();
        }
        let mut guard = self.host_buckets.write().await;
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(BucketState::new())))
            .clone()
    }

    async fn get_job_bucket(&self, job_id: u64) -> Arc<Mutex<BucketState>> {
        if let Some(existing) = self.job_buckets.read().await.get(&job_id) {
            return existing.clone();
        }
        let mut guard = self.job_buckets.write().await;
        guard
            .entry(job_id)
            .or_insert_with(|| Arc::new(Mutex::new(BucketState::new())))
            .clone()
    }

    /// Reserves byte budget across global, host, and per-job buckets, sleeping outside all locks
    /// in small cancellable slices so pause/cancel or live limit changes react promptly.
    pub async fn throttle<F>(&self, job_id: u64, host: &str, bytes: u64, job_limit_bps: u64, is_cancelled: F)
    where
        F: Fn() -> bool,
    {
        if bytes == 0 {
            return;
        }

        let mut wait = Duration::ZERO;

        let global_lim = self.effective_global_limit();
        if global_lim > 0 {
            let mut b = self.global_bucket.lock().await;
            wait = wait.max(b.reserve(bytes, global_lim));
        }

        let host_lim = self.effective_host_limit(host).await;
        if host_lim > 0 {
            let bucket = self.get_host_bucket(host).await;
            let mut b = bucket.lock().await;
            wait = wait.max(b.reserve(bytes, host_lim));
        }

        if job_limit_bps > 0 {
            let bucket = self.get_job_bucket(job_id).await;
            let mut b = bucket.lock().await;
            wait = wait.max(b.reserve(bytes, job_limit_bps));
        }

        if wait.is_zero() {
            return;
        }

        let deadline = Instant::now() + wait;
        loop {
            if is_cancelled() {
                break;
            }
            // If all applicable caps were raised to unlimited mid-sleep, wake promptly.
            if self.effective_global_limit() == 0 && job_limit_bps == 0 && self.effective_host_limit(host).await == 0 {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let step = (deadline - now).min(Duration::from_millis(25));
            tokio::time::sleep(step).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shared_global_limiter_paces_combined_transfers() {
        let limiter = BandwidthLimiter::new(
            &SpeedLimiterSettings {
                enabled: true,
                global_speed_limit: 20_000, // 20 KB/s
            },
            &[],
        );

        let start = Instant::now();
        // Two jobs requesting 4 KB each = 8 KB total (~300ms after 100ms burst credit).
        let a = limiter.clone();
        let b = limiter.clone();
        tokio::join!(
            a.throttle(1, "127.0.0.1", 4_000, 0, || false),
            b.throttle(2, "127.0.0.1", 4_000, 0, || false),
        );
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(320),
            "expected shared limiter delay >= 320ms, got {:?}",
            elapsed
        );
    }

    #[tokio::test]
    async fn live_settings_update_disables_throttle() {
        let limiter = BandwidthLimiter::new(
            &SpeedLimiterSettings {
                enabled: true,
                global_speed_limit: 1024,
            },
            &[],
        );
        assert_eq!(limiter.effective_global_limit(), 1024);
        limiter
            .update_settings(
                &SpeedLimiterSettings {
                    enabled: false,
                    global_speed_limit: 1024,
                },
                &[],
            )
            .await;
        assert_eq!(limiter.effective_global_limit(), 0);
    }
}
