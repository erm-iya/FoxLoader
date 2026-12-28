//! Chrome/Firefox Native Messaging stdio bridge (4-byte native-endian length-prefixed JSON).
//! stdout carries ONLY protocol frames; all diagnostics go to stderr (E02).

use crate::manager::{BatchInteractiveReq, DownloadManager, InteractiveReq};
use crate::owner::ProfileOwnerGuard;
use crate::settings::resolve_config_path;
use crate::storage::TransactionalFileSaver;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

pub fn ensure_desktop_running() {
    #[cfg(all(target_os = "windows", not(feature = "test-harness")))]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq ErmiyaDesktop.exe"])
            .output();

        let is_running = match output {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains("ErmiyaDesktop.exe"),
            Err(_) => false,
        };

        if !is_running {
            if let Ok(exe_path) = std::env::current_exe() {
                if let Some(dir) = exe_path.parent() {
                    let candidates = [
                        dir.join("ErmiyaDesktop.exe"),
                        dir.join("ReleaseOutput").join("ErmiyaDesktop.exe"),
                        PathBuf::from(r"C:\Program Files\FoxLoader\ErmiyaDesktop.exe"),
                    ];
                    for candidate in candidates {
                        if candidate.exists() {
                            let _ = std::process::Command::new(&candidate)
                                .current_dir(candidate.parent().unwrap_or(dir))
                                .spawn();
                            break;
                        }
                    }
                }
            }
        }
    }
}

async fn resolve_live_owner_url() -> Option<String> {
    let config_dir = resolve_config_path("database.json")
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));

    let owner = ProfileOwnerGuard::read_owner(&config_dir)?;
    if ProfileOwnerGuard::probe_live_owner(&owner).await {
        Some(format!("http://127.0.0.1:{}", owner.port))
    } else {
        None
    }
}

async fn forward_interactive(
    manager: &DownloadManager,
    url: String,
    file_name: String,
) -> Result<String, String> {
    let clean_name = TransactionalFileSaver::sanitize_filename(&file_name);
    if let Some(base_url) = resolve_live_owner_url().await {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(2500))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;
        let resp = client
            .post(format!("{base_url}/add_interactive"))
            .json(&InteractiveReq {
                url: url.clone(),
                file_name: clean_name.clone(),
            })
            .send()
            .await
            .map_err(|e| format!("Owner delivery failed: {e}"))?;
        if resp.status().is_success() {
            return Ok("owner".to_string());
        }
        return Err(format!("Owner rejected request with HTTP {}", resp.status()));
    }

    manager
        .push_interactive(InteractiveReq {
            url,
            file_name: clean_name,
        })
        .await;
    Ok("queued_local".to_string())
}

async fn forward_batch_interactive(
    manager: &DownloadManager,
    req: BatchInteractiveReq,
) -> Result<String, String> {
    if let Some(base_url) = resolve_live_owner_url().await {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(2500))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;
        let resp = client
            .post(format!("{base_url}/add_batch_interactive"))
            .json(&req)
            .send()
            .await
            .map_err(|e| format!("Owner delivery failed: {e}"))?;
        if resp.status().is_success() {
            return Ok("owner".to_string());
        }
        return Err(format!("Owner rejected batch request with HTTP {}", resp.status()));
    }

    manager.push_batch_interactive(req).await;
    Ok("queued_local".to_string())
}

fn write_native_frame<W: Write>(stdout: &mut W, value: &serde_json::Value) -> std::io::Result<()> {
    let encoded = serde_json::to_string(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let len_bytes = (encoded.len() as u32).to_ne_bytes();
    stdout.write_all(&len_bytes)?;
    stdout.write_all(encoded.as_bytes())?;
    stdout.flush()
}

/// Processes a single Native Messaging JSON value using a valid Tokio runtime handle.
pub async fn handle_native_message(
    manager: &DownloadManager,
    val: &serde_json::Value,
) -> serde_json::Value {
    let action = val.get("action").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "add_interactive" => {
            let url = val.get("url").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let file_name = val
                .get("file_name")
                .and_then(|v| v.as_str())
                .unwrap_or("downloaded_file")
                .to_string();
            if url.is_empty() {
                return serde_json::json!({ "status": "error", "error": "Missing url" });
            }
            match forward_interactive(manager, url, file_name).await {
                Ok(target) => {
                    ensure_desktop_running();
                    serde_json::json!({ "status": "ok", "delivered_to": target })
                }
                Err(err) => serde_json::json!({ "status": "error", "error": err }),
            }
        }
        "add_batch_interactive" => {
            let page_url = val
                .get("page_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let links: Vec<crate::manager::BatchInteractiveLink> = val
                .get("links")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            if links.is_empty() {
                return serde_json::json!({ "status": "error", "error": "Missing links" });
            }
            let req = BatchInteractiveReq { page_url, links };
            match forward_batch_interactive(manager, req).await {
                Ok(target) => {
                    ensure_desktop_running();
                    serde_json::json!({ "status": "ok", "delivered_to": target })
                }
                Err(err) => serde_json::json!({ "status": "error", "error": err }),
            }
        }
        "ping" | "launch" => {
            ensure_desktop_running();
            let live = resolve_live_owner_url().await.is_some();
            serde_json::json!({ "status": "ok", "core_online": live })
        }
        other => {
            serde_json::json!({ "status": "error", "error": format!("Unknown action '{other}'") })
        }
    }
}

/// Runs the Native Messaging loop synchronously on the current async runtime (standalone `--native` mode).
pub async fn run_native_stdio_once(manager: DownloadManager) {
    let handle = tokio::runtime::Handle::current();
    let _ = tokio::task::spawn_blocking(move || {
        run_blocking_loop(manager, handle);
    })
    .await;
}

/// Launches the Native Messaging stdio loop on a background thread bound to the active Tokio handle.
pub fn run_native_messaging_loop(manager: DownloadManager, handle: tokio::runtime::Handle) {
    std::thread::spawn(move || {
        run_blocking_loop(manager, handle);
    });
}

fn run_blocking_loop(manager: DownloadManager, handle: tokio::runtime::Handle) {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();

    loop {
        let mut len_bytes = [0u8; 4];
        if stdin.read_exact(&mut len_bytes).is_err() {
            break;
        }

        let msg_len = u32::from_ne_bytes(len_bytes) as usize;
        if msg_len == 0 || msg_len > 10 * 1024 * 1024 {
            eprintln!("Native messaging invalid frame length: {msg_len}");
            break;
        }

        let mut buffer = vec![0u8; msg_len];
        if stdin.read_exact(&mut buffer).is_err() {
            break;
        }

        let response = match serde_json::from_slice::<serde_json::Value>(&buffer) {
            Ok(val) => handle.block_on(handle_native_message(&manager, &val)),
            Err(e) => serde_json::json!({ "status": "error", "error": format!("Invalid JSON: {e}") }),
        };

        if let Err(e) = write_native_frame(&mut stdout, &response) {
            eprintln!("Native messaging write error: {e}");
            break;
        }
    }
}
