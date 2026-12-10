//! Archive extraction utilities for FoxLoader.
//! Automatically extracts compressed archives (.zip, .tar.gz) upon completion.
//! Inspired by Mister Download Manager's post-download extraction architecture.

use std::path::Path;

pub fn is_archive(filename: &str) -> bool {
    let lower = filename.to_lowercase();
    lower.ends_with(".zip") || lower.ends_with(".tar.gz") || lower.ends_with(".tar") || lower.ends_with(".7z") || lower.ends_with(".rar")
}

pub async fn auto_extract_archive(file_path: &str, output_folder: Option<&str>) -> Result<String, String> {
    let path = Path::new(file_path);
    if !path.exists() {
        return Err("Archive file does not exist on disk".to_string());
    }

    let dest = if let Some(out) = output_folder {
        out.to_string()
    } else {
        path.parent().unwrap_or(Path::new(".")).to_string_lossy().to_string()
    };

    let filename = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    
    // Windows built-in tar (bsdtar) handles zip, tar, tar.gz natively out of the box
    if filename.ends_with(".zip") || filename.ends_with(".tar.gz") || filename.ends_with(".tar") {
        let status = tokio::process::Command::new("tar")
            .arg("-xf")
            .arg(file_path)
            .arg("-C")
            .arg(&dest)
            .status()
            .await
            .map_err(|e| format!("Failed to spawn extraction process: {}", e))?;

        if status.success() {
            return Ok(format!("Successfully extracted archive to {}", dest));
        } else {
            return Err(format!("Extraction exited with error code: {:?}", status.code()));
        }
    }

    Err("Archive format requires dedicated external unpacker".to_string())
}
