//! Single-owner profile lock and live-daemon discovery.
//! Ensures only one process owns database.json and background workers per profile.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct OwnerMetadata {
    pub pid: u32,
    pub port: u16,
}

pub struct ProfileOwnerGuard {
    lock_path: PathBuf,
}

impl ProfileOwnerGuard {
    pub fn lock_path_for(config_dir: &Path) -> PathBuf {
        config_dir.join("owner.lock")
    }

    pub fn read_owner(config_dir: &Path) -> Option<OwnerMetadata> {
        let path = Self::lock_path_for(config_dir);
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<OwnerMetadata>(&text).ok()
    }

    /// Probes the loopback HTTP port recorded by an owner to confirm it is actually alive.
    pub async fn probe_live_owner(meta: &OwnerMetadata) -> bool {
        if meta.port == 0 {
            return false;
        }
        let client = match reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(500))
            .build()
        {
            Ok(c) => c,
            Err(_) => return false,
        };
        let url = format!("http://127.0.0.1:{}/status", meta.port);
        match client.get(url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    /// Checks whether a PID appears alive without spawning disruptive actions.
    #[cfg(windows)]
    fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if pid == std::process::id() {
            return true;
        }
        let filter = format!("PID eq {pid}");
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &filter, "/NH", "/FO", "CSV"])
            .output();
        match output {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                stdout.contains(&format!("\"{pid}\""))
            }
            // Fail closed: assume alive if process check itself fails.
            Err(_) => true,
        }
    }

    #[cfg(not(windows))]
    fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if pid == std::process::id() {
            return true;
        }
        Path::new(&format!("/proc/{pid}")).exists()
    }

    /// Acquires exclusive ownership of the profile directory before loading DB or starting workers.
    pub fn acquire(config_dir: &Path, port: u16) -> Result<Self, String> {
        std::fs::create_dir_all(config_dir)
            .map_err(|e| format!("Failed to create profile directory: {e}"))?;
        let lock_path = Self::lock_path_for(config_dir);

        for attempt in 0..2 {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let meta = OwnerMetadata {
                        pid: std::process::id(),
                        port,
                    };
                    let json = serde_json::to_string_pretty(&meta)
                        .map_err(|e| format!("Failed to serialize owner metadata: {e}"))?;
                    file.write_all(json.as_bytes())
                        .and_then(|_| file.sync_all())
                        .map_err(|e| {
                            let _ = std::fs::remove_file(&lock_path);
                            format!("Failed to write owner lock: {e}")
                        })?;
                    return Ok(Self { lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Some(existing) = Self::read_owner(config_dir) {
                        if Self::is_pid_alive(existing.pid) {
                            return Err(format!(
                                "Profile is already owned by PID {} (port {})",
                                existing.pid, existing.port
                            ));
                        }
                        // Recover stale lock left behind by a crashed process.
                        if attempt == 0 {
                            let _ = std::fs::remove_file(&lock_path);
                            continue;
                        }
                    } else if attempt == 0 {
                        // Lock file may be mid-creation; wait briefly before checking again.
                        std::thread::sleep(Duration::from_millis(50));
                        if let Ok(meta) = std::fs::metadata(&lock_path) {
                            if meta.len() == 0 {
                                return Err("Profile lock is currently being initialized by another process".to_string());
                            }
                        }
                        let _ = std::fs::remove_file(&lock_path);
                        continue;
                    }
                    return Err("Profile lock already exists and could not be acquired".to_string());
                }
                Err(e) => return Err(format!("Failed to open owner lock: {e}")),
            }
        }

        Err("Profile lock could not be acquired".to_string())
    }

    /// Updates the bound loopback port recorded in the lock file once the listener is ready.
    pub fn update_port(&self, port: u16) -> Result<(), String> {
        let meta = OwnerMetadata {
            pid: std::process::id(),
            port,
        };
        let json = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
        let tmp = self.lock_path.with_extension("lock.tmp");
        let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(json.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                e.to_string()
            })?;
        drop(file);
        std::fs::rename(&tmp, &self.lock_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }

    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }
}

impl Drop for ProfileOwnerGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}
