//! Model Context Protocol (MCP) server for FoxLoader.
//! Allows AI assistants (Antigravity, Claude, Cursor, VS Code) to inspect, add, and manage downloads.
//! Architecture and stdio tool specifications inspired by Mister Download Manager (mdm-mcp).
//! Licensed under GNU General Public License v3.0 or later.

use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::manager::DownloadManager;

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

pub async fn run_mcp_stdio_server(manager: Arc<DownloadManager>) {
    eprintln!("FoxLoader MCP Server started on stdio. Listening for JSON-RPC requests...");
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    let mut line = String::new();

    while let Ok(n) = reader.read_line(&mut line).await {
        if n == 0 { break; }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            line.clear();
            continue;
        }

        if let Ok(req) = serde_json::from_str::<JsonRpcRequest>(trimmed) {
            let req_id = req.id.clone().unwrap_or(Value::Null);
            let resp = handle_mcp_method(&manager, req).await;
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

async fn handle_mcp_method(manager: &Arc<DownloadManager>, req: JsonRpcRequest) -> Result<Value, Value> {
    match req.method.as_str() {
        "initialize" => {
            Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "foxloader-mcp",
                    "version": "1.3.0"
                }
            }))
        }
        "notifications/initialized" => {
            Ok(json!({}))
        }
        "tools/list" => {
            Ok(json!({
                "tools": [
                    {
                        "name": "list_downloads",
                        "description": "Lists all current, active, completed, or queued downloads in FoxLoader.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "status_filter": {
                                    "type": "string",
                                    "description": "Optional filter: 'downloading', 'completed', 'paused'"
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
            }))
        }
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));

            match tool_name {
                "list_downloads" => {
                    let jobs = manager.get_all_status().await;
                    let text = serde_json::to_string_pretty(&jobs).unwrap_or_default();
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

                    let id = manager.add_download(url.clone(), file_name, save_path, start, "main".to_string()).await;
                    Ok(json!({
                        "content": [{
                            "type": "text",
                            "text": format!("Successfully added download #{} for URL: {}", id, url)
                        }]
                    }))
                }
                "pause_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    manager.pause_job(id).await;
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Paused download #{}", id) }]
                    }))
                }
                "resume_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    manager.resume_job(id).await;
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Resumed download #{}", id) }]
                    }))
                }
                "delete_download" => {
                    let id = arguments.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    let del_disk = arguments.get("delete_from_disk").and_then(|v| v.as_bool()).unwrap_or(false);
                    manager.delete_job(id, del_disk).await;
                    Ok(json!({
                        "content": [{ "type": "text", "text": format!("Deleted download #{} (from disk: {})", id, del_disk) }]
                    }))
                }
                _ => {
                    Err(json!({ "code": -32601, "message": format!("Tool not found: {}", tool_name) }))
                }
            }
        }
        _ => {
            Err(json!({ "code": -32601, "message": format!("Method not found: {}", req.method) }))
        }
    }
}
