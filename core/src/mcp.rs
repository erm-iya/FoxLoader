//! Model Context Protocol (MCP) server for FoxLoader.
//! Allows AI assistants (Antigravity, Claude, Cursor, VS Code) to inspect, add, and manage downloads.
//! Architecture and stdio tool specifications inspired by Mister Download Manager (mdm-mcp).
//! Licensed under the MIT License (see LICENSE and THIRD_PARTY_NOTICES.md).

use crate::manager::DownloadManager;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Serialize, Deserialize, Debug)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    pub params: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

enum McpBackend {
    Remote { base_url: String, client: reqwest::Client },
    Local { manager: Arc<DownloadManager>, _guard: crate::owner::ProfileOwnerGuard },
}

async fn connect_mcp_backend(manager: Arc<DownloadManager>) -> Result<McpBackend, String> {
    let config_dir = crate::settings::resolve_config_path("database.json")
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    // Prefer the live profile owner over HTTP so two writers never touch database.json.
    if let Some(owner) = crate::owner::ProfileOwnerGuard::read_owner(&config_dir) {
        if crate::owner::ProfileOwnerGuard::probe_live_owner(&owner).await {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .map_err(|e| format!("Failed to build MCP loopback client: {e}"))?;
            return Ok(McpBackend::Remote {
                base_url: format!("http://127.0.0.1:{}", owner.port),
                client,
            });
        }
    }

    // No live owner responded: take exclusive lock and load existing history safely before serving.
    let guard = crate::owner::ProfileOwnerGuard::acquire(&config_dir, 0)?;
    manager.load_db().await;
    if let Some(err) = manager.db_error().await {
        return Err(err);
    }
    Ok(McpBackend::Local {
        manager,
        _guard: guard,
    })
}

fn filter_status_items(items: Vec<Value>, status_filter: Option<&str>) -> Vec<Value> {
    let Some(raw) = status_filter else {
        return items;
    };
    let needle = raw.trim().to_ascii_lowercase();
    if needle.is_empty() || needle == "all" {
        return items;
    }

    items
        .into_iter()
        .filter(|item| {
            let text = item
                .get("status_text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match needle.as_str() {
                "downloading" | "active" => {
                    text.starts_with("downloading")
                        || text == "starting..."
                        || text == "resuming..."
                        || text == "finalizing..."
                }
                "completed" => text == "completed",
                "paused" => text.starts_with("paused"),
                "queued" => text == "added to queue" || text == "waiting in queue",
                "failed" | "error" => text.contains("failed") || text.contains("error"),
                other => text.contains(other),
            }
        })
        .collect()
}

pub async fn run_mcp_stdio_server(manager: Arc<DownloadManager>) {
    eprintln!("FoxLoader MCP Server started on stdio. Listening for JSON-RPC requests...");
    let backend = match connect_mcp_backend(manager).await {
        Ok(b) => b,
        Err(err) => {
            eprintln!("MCP backend unavailable: {err}");
            std::process::exit(1);
        }
    };

    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    let mut line = String::new();

    while let Ok(n) = reader.read_line(&mut line).await {
        if n == 0 {
            break;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            line.clear();
            continue;
        }

        if let Ok(req) = serde_json::from_str::<JsonRpcRequest>(trimmed) {
            // JSON-RPC 2.0 notifications omit `id` and MUST NOT receive a response (R09).
            let Some(req_id) = req.id.clone() else {
                let _ = handle_mcp_method(&backend, req).await;
                line.clear();
                continue;
            };

            let resp = handle_mcp_method(&backend, req).await;
            let (result, error) = match resp {
                Ok(res) => (Some(res), None),
                Err(err) => (None, Some(err)),
            };

            let json_resp = JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: req_id,
                result,
                error,
            };

            if let Ok(mut out_str) = serde_json::to_string(&json_resp) {
                out_str.push('\n');
                let _ = stdout.write_all(out_str.as_bytes()).await;
                let _ = stdout.flush().await;
            }
        }

        line.clear();
    }
}

async fn handle_mcp_method(backend: &McpBackend, req: JsonRpcRequest) -> Result<Value, Value> {
    match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": "foxloader-mcp",
                "version": "1.3.0"
            }
        })),
        "notifications/initialized" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": [
                {
                    "name": "list_downloads",
                    "description": "Lists all current, active, completed, or queued downloads in FoxLoader.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "status_filter": {
                                "type": "string",
                                "description": "Optional filter: 'downloading', 'completed', 'paused', 'queued', 'failed'"
                            }
                        }
                    }
                },
                {
                    "name": "add_download",
                    "description": "Adds a new HTTP/HTTPS or BitTorrent Magnet link to FoxLoader.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "url": { "type": "string", "description": "URL or magnet link to download" },
                            "file_name": { "type": "string", "description": "Optional custom file name" },
                            "save_path": { "type": "string", "description": "Optional custom save directory" },
                            "start_immediately": { "type": "boolean", "description": "Whether to start downloading right now" }
                        },
                        "required": ["url"]
                    }
                },
                {
                    "name": "pause_download",
                    "description": "Pauses an active download by its numeric ID.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "description": "The download ID" }
                        },
                        "required": ["id"]
                    }
                },
                {
                    "name": "resume_download",
                    "description": "Resumes a paused download by its numeric ID.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "description": "The download ID" }
                        },
                        "required": ["id"]
                    }
                },
                {
                    "name": "delete_download",
                    "description": "Deletes a download by its numeric ID.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "description": "The download ID" },
                            "delete_from_disk": { "type": "boolean", "description": "Whether to delete the downloaded file from disk" }
                        },
                        "required": ["id"]
                    }
                }
            ]
        })),
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));

            match tool_name {
                "list_downloads" => {
                    let status_filter = arguments.get("status_filter").and_then(|v| v.as_str());
                    let items: Vec<Value> = match backend {
                        McpBackend::Remote { base_url, client } => {
                            let resp = client
                                .get(format!("{base_url}/status"))
                                .send()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": format!("Owner unreachable: {e}") }))?;
                            if !resp.status().is_success() {
                                return Err(json!({
                                    "code": -32000,
                                    "message": format!("Owner /status returned HTTP {}", resp.status())
                                }));
                            }
                            resp.json()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": e.to_string() }))?
                        }
                        McpBackend::Local { manager, .. } => {
                            let jobs = manager.get_all_status().await;
                            serde_json::to_value(jobs)
                                .ok()
                                .and_then(|v| v.as_array().cloned())
                                .unwrap_or_default()
                        }
                    };
                    let filtered = filter_status_items(items, status_filter);
                    let text = serde_json::to_string_pretty(&filtered).unwrap_or_default();
                    Ok(json!({
                        "content": [{ "type": "text", "text": text }]
                    }))
                }
                "add_download" => {
                    let url = arguments.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let file_name = arguments.get("file_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let save_path = arguments.get("save_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let start = arguments.get("start_immediately").and_then(|v| v.as_bool()).unwrap_or(true);

                    if url.is_empty() {
                        return Err(json!({ "code": -32602, "message": "Missing 'url' parameter" }));
                    }

                    let id = match backend {
                        McpBackend::Remote { base_url, client } => {
                            let resp = client
                                .post(format!("{base_url}/add"))
                                .json(&json!({
                                    "url": url,
                                    "file_name": file_name,
                                    "save_path": save_path,
                                    "start_immediately": start,
                                    "queue": "main"
                                }))
                                .send()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": format!("Owner unreachable: {e}") }))?;
                            if !resp.status().is_success() {
                                let msg = resp.text().await.unwrap_or_default();
                                return Err(json!({ "code": -32000, "message": format!("Add failed: {msg}") }));
                            }
                            let body: Value = resp
                                .json()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": e.to_string() }))?;
                            body.get("id").and_then(|v| v.as_u64()).unwrap_or(0)
                        }
                        McpBackend::Local { manager, .. } => manager
                            .add_download(url.clone(), file_name, save_path, start, "main".to_string())
                            .await
                            .map_err(|e| json!({ "code": -32000, "message": e }))?,
                    };
                    Ok(json!({
                        "content": [{
                            "type": "text",
                            "text": format!("Successfully added download #{} for URL: {}", id, url)
                        }]
                    }))
                }
                "pause_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    match backend {
                        McpBackend::Remote { base_url, client } => {
                            let resp = client
                                .post(format!("{base_url}/pause"))
                                .json(&json!({ "id": id }))
                                .send()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": format!("Owner unreachable: {e}") }))?;
                            if !resp.status().is_success() {
                                let msg = resp.text().await.unwrap_or_default();
                                return Err(json!({ "code": -32002, "message": format!("Pause failed: {msg}") }));
                            }
                        }
                        McpBackend::Local { manager, .. } => {
                            manager
                                .pause_job(id)
                                .await
                                .map_err(|e| json!({ "code": -32002, "message": e }))?;
                        }
                    }
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Paused download #{}", id) }]
                    }))
                }
                "resume_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    match backend {
                        McpBackend::Remote { base_url, client } => {
                            let resp = client
                                .post(format!("{base_url}/resume"))
                                .json(&json!({ "id": id }))
                                .send()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": format!("Owner unreachable: {e}") }))?;
                            if !resp.status().is_success() {
                                let msg = resp.text().await.unwrap_or_default();
                                return Err(json!({ "code": -32002, "message": format!("Resume failed: {msg}") }));
                            }
                        }
                        McpBackend::Local { manager, .. } => {
                            manager
                                .resume_job(id)
                                .await
                                .map_err(|e| json!({ "code": -32002, "message": e }))?;
                        }
                    }
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Resumed download #{}", id) }]
                    }))
                }
                "delete_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    let del_disk = arguments.get("delete_from_disk").and_then(|v| v.as_bool()).unwrap_or(false);
                    match backend {
                        McpBackend::Remote { base_url, client } => {
                            let resp = client
                                .post(format!("{base_url}/delete"))
                                .json(&json!({ "id": id, "delete_from_disk": del_disk }))
                                .send()
                                .await
                                .map_err(|e| json!({ "code": -32000, "message": format!("Owner unreachable: {e}") }))?;
                            if !resp.status().is_success() {
                                let msg = resp.text().await.unwrap_or_default();
                                return Err(json!({ "code": -32002, "message": format!("Delete failed: {msg}") }));
                            }
                        }
                        McpBackend::Local { manager, .. } => {
                            manager
                                .delete_job(id, del_disk)
                                .await
                                .map_err(|e| json!({ "code": -32002, "message": e }))?;
                        }
                    }
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Deleted download #{} (from disk: {})", id, del_disk) }]
                    }))
                }
                _ => Err(json!({ "code": -32601, "message": format!("Tool not found: {}", tool_name) })),
            }
        }
        _ => Err(json!({ "code": -32601, "message": format!("Method not found: {}", req.method) })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_filter_excludes_non_matching_jobs() {
        let items = vec![
            json!({ "id": 1, "status_text": "Downloading (4 chunks)" }),
            json!({ "id": 2, "status_text": "Completed" }),
            json!({ "id": 3, "status_text": "Paused (Loaded)" }),
        ];
        let paused = filter_status_items(items.clone(), Some("paused"));
        assert_eq!(paused.len(), 1);
        assert_eq!(paused[0]["id"], 3);

        let active = filter_status_items(items, Some("downloading"));
        assert_eq!(active.len(), 1);
        assert_eq!(active[0]["id"], 1);
    }
}
