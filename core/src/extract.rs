//! Safe archive extraction utilities for FoxLoader (R12 / FEAT-009).
//! Supports ZIP, TAR, TAR.GZ/TGZ, 7z, and RAR using staged extraction, path-traversal
//! protection, automatic destination creation, and atomic cleanup on error.

use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static EXTRACT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    SevenZ,
    Rar,
}

impl ArchiveFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::Tar => "tar",
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::SevenZ => "7z",
            ArchiveFormat::Rar => "rar",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractOutcome {
    pub success: bool,
    pub code: String,
    pub format: Option<String>,
    pub destination: String,
    pub extracted_files: Vec<String>,
    pub message: String,
}

pub fn detect_archive_format(filename: &str) -> Option<ArchiveFormat> {
    let lower = filename.to_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        Some(ArchiveFormat::TarGz)
    } else if lower.ends_with(".zip") {
        Some(ArchiveFormat::Zip)
    } else if lower.ends_with(".tar") {
        Some(ArchiveFormat::Tar)
    } else if lower.ends_with(".7z") {
        Some(ArchiveFormat::SevenZ)
    } else if lower.ends_with(".rar") {
        Some(ArchiveFormat::Rar)
    } else {
        None
    }
}

pub fn is_archive(filename: &str) -> bool {
    detect_archive_format(filename).is_some()
}

/// Validates that an archive entry path cannot escape the destination directory (Zip Slip).
pub fn is_safe_archive_entry(raw_entry: &str) -> bool {
    let trimmed = raw_entry.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    // Reject Windows drive-letter or UNC prefixes like "C:\..." or "\\server\share".
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }

    let normalized = trimmed.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            return false;
        }
    }

    for comp in Path::new(&normalized).components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
            Component::CurDir | Component::Normal(_) => {}
        }
    }

    true
}

fn find_seven_zip_exe() -> Option<PathBuf> {
    // Check PATH first via simple candidate resolution, then common Windows locations.
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in ["7z.exe", "7z"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let mut fallbacks = vec![
        PathBuf::from(r"C:\Program Files\7-Zip\7z.exe"),
        PathBuf::from(r"C:\Program Files (x86)\7-Zip\7z.exe"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        fallbacks.push(PathBuf::from(local).join("Microsoft").join("WindowsApps").join("7z.exe"));
    }
    fallbacks.into_iter().find(|p| p.is_file())
}

async fn list_entries_tar(file_path: &Path) -> Result<Vec<String>, String> {
    let output = tokio::process::Command::new("tar")
        .arg("-tf")
        .arg(file_path)
        .output()
        .await
        .map_err(|e| format!("Failed to spawn tar listing: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("Archive listing failed (exit {:?})", output.status.code())
        } else {
            stderr
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

async fn list_entries_7z(seven_zip: &Path, file_path: &Path) -> Result<Vec<String>, String> {
    let output = tokio::process::Command::new(seven_zip)
        .arg("l")
        .arg("-slt")
        .arg("-p-")
        .arg("--")
        .arg(file_path)
        .output()
        .await
        .map_err(|e| format!("Failed to spawn 7z listing: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("7z listing failed (exit {:?})", output.status.code())
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    let mut in_entries = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "----------" {
            in_entries = true;
            continue;
        }
        if in_entries {
            if let Some(p) = trimmed.strip_prefix("Path = ") {
                let entry = p.trim();
                if !entry.is_empty() {
                    entries.push(entry.to_string());
                }
            }
        }
    }
    Ok(entries)
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?
            .to_path_buf();
        if path.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

fn publish_staged_files(staging_dir: &Path, dest_dir: &Path, overwrite: bool) -> Result<Vec<String>, (String, String)> {
    let mut rel_files = Vec::new();
    collect_relative_files(staging_dir, staging_dir, &mut rel_files)
        .map_err(|e| ("io_error".to_string(), format!("Failed scanning extracted files: {e}")))?;

    if !overwrite {
        for rel in &rel_files {
            let target = dest_dir.join(rel);
            if target.exists() {
                return Err((
                    "destination_conflict".to_string(),
                    format!("Destination file already exists: {}", rel.display()),
                ));
            }
        }
    }

    let mut published = Vec::with_capacity(rel_files.len());
    for rel in rel_files {
        let src = staging_dir.join(&rel);
        let dst = dest_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ("io_error".to_string(), format!("Failed creating output folder: {e}"))
            })?;
        }
        if dst.exists() && overwrite {
            let _ = std::fs::remove_file(&dst);
        }
        if let Err(_) = std::fs::rename(&src, &dst) {
            std::fs::copy(&src, &dst).map_err(|e| {
                ("io_error".to_string(), format!("Failed publishing extracted file {}: {e}", rel.display()))
            })?;
            let _ = std::fs::remove_file(&src);
        }
        published.push(rel.to_string_lossy().replace('\\', "/"));
    }

    published.sort();
    Ok(published)
}

pub async fn extract_archive_detailed(
    file_path: &str,
    output_folder: Option<&str>,
    overwrite: bool,
) -> ExtractOutcome {
    let path = Path::new(file_path);
    let dest_path = match output_folder {
        Some(out) if !out.trim().is_empty() => PathBuf::from(out.trim()),
        _ => path.parent().unwrap_or(Path::new(".")).to_path_buf(),
    };
    let dest_str = dest_path.to_string_lossy().to_string();

    if !path.is_file() {
        return ExtractOutcome {
            success: false,
            code: "not_found".to_string(),
            format: None,
            destination: dest_str,
            extracted_files: Vec::new(),
            message: "Archive file does not exist on disk".to_string(),
        };
    }

    let filename = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let Some(format) = detect_archive_format(&filename) else {
        return ExtractOutcome {
            success: false,
            code: "unsupported_format".to_string(),
            format: None,
            destination: dest_str,
            extracted_files: Vec::new(),
            message: format!("Unsupported archive format: {filename}"),
        };
    };

    // Ensure target destination folder exists before extraction (R12).
    if let Err(e) = tokio::fs::create_dir_all(&dest_path).await {
        return ExtractOutcome {
            success: false,
            code: "destination_unwritable".to_string(),
            format: Some(format.as_str().to_string()),
            destination: dest_str,
            extracted_files: Vec::new(),
            message: format!("Could not create destination folder: {e}"),
        };
    }

    let seq = EXTRACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging_dir = dest_path.join(format!(".foxloader-extract-{}-{seq}.tmp", std::process::id()));
    if let Err(e) = tokio::fs::create_dir_all(&staging_dir).await {
        return ExtractOutcome {
            success: false,
            code: "destination_unwritable".to_string(),
            format: Some(format.as_str().to_string()),
            destination: dest_str,
            extracted_files: Vec::new(),
            message: format!("Could not create staging folder: {e}"),
        };
    }

    let run_result = run_staged_extract(path, format, &staging_dir).await;
    match run_result {
        Ok(()) => {
            let staging_clone = staging_dir.clone();
            let dest_clone = dest_path.clone();
            let publish = tokio::task::spawn_blocking(move || {
                publish_staged_files(&staging_clone, &dest_clone, overwrite)
            })
            .await;

            let _ = tokio::fs::remove_dir_all(&staging_dir).await;

            match publish {
                Ok(Ok(files)) => ExtractOutcome {
                    success: true,
                    code: "ok".to_string(),
                    format: Some(format.as_str().to_string()),
                    destination: dest_str.clone(),
                    extracted_files: files.clone(),
                    message: format!("Extracted {} file(s) to {}", files.len(), dest_str),
                },
                Ok(Err((code, msg))) => ExtractOutcome {
                    success: false,
                    code,
                    format: Some(format.as_str().to_string()),
                    destination: dest_str,
                    extracted_files: Vec::new(),
                    message: msg,
                },
                Err(e) => ExtractOutcome {
                    success: false,
                    code: "internal_error".to_string(),
                    format: Some(format.as_str().to_string()),
                    destination: dest_str,
                    extracted_files: Vec::new(),
                    message: format!("Extraction publish failed: {e}"),
                },
            }
        }
        Err((code, msg)) => {
            let _ = tokio::fs::remove_dir_all(&staging_dir).await;
            ExtractOutcome {
                success: false,
                code,
                format: Some(format.as_str().to_string()),
                destination: dest_str,
                extracted_files: Vec::new(),
                message: msg,
            }
        }
    }
}

async fn run_staged_extract(
    file_path: &Path,
    format: ArchiveFormat,
    staging_dir: &Path,
) -> Result<(), (String, String)> {
    let use_seven_zip = matches!(format, ArchiveFormat::SevenZ | ArchiveFormat::Rar);

    if use_seven_zip {
        if let Some(seven_zip) = find_seven_zip_exe() {
            let entries = list_entries_7z(&seven_zip, file_path)
                .await
                .map_err(|e| ("extract_failed".to_string(), e))?;
            for entry in &entries {
                if !is_safe_archive_entry(entry) {
                    return Err((
                        "unsafe_path".to_string(),
                        format!("Blocked unsafe archive entry path: {entry}"),
                    ));
                }
            }
            let out_arg = format!("-o{}", staging_dir.display());
            let output = tokio::process::Command::new(&seven_zip)
                .arg("x")
                .arg("-y")
                .arg("-p-")
                .arg(&out_arg)
                .arg("--")
                .arg(file_path)
                .output()
                .await
                .map_err(|e| ("tool_missing".to_string(), format!("Failed to spawn 7z: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err((
                    "extract_failed".to_string(),
                    if stderr.is_empty() {
                        format!("7z extraction failed with code {:?}", output.status.code())
                    } else {
                        stderr
                    },
                ));
            }
            return Ok(());
        }

        // Fallback to bsdtar (libarchive on Windows 11 supports 7z and unencrypted RAR).
        let entries = list_entries_tar(file_path).await.map_err(|e| {
            (
                "tool_missing".to_string(),
                format!("7z tool not found and tar could not inspect archive: {e}"),
            )
        })?;
        for entry in &entries {
            if !is_safe_archive_entry(entry) {
                return Err((
                    "unsafe_path".to_string(),
                    format!("Blocked unsafe archive entry path: {entry}"),
                ));
            }
        }
        let output = tokio::process::Command::new("tar")
            .arg("-xf")
            .arg(file_path)
            .arg("-C")
            .arg(staging_dir)
            .output()
            .await
            .map_err(|e| ("tool_missing".to_string(), format!("Failed to spawn tar: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err((
                "extract_failed".to_string(),
                if stderr.is_empty() {
                    format!("Extraction failed with code {:?}", output.status.code())
                } else {
                    stderr
                },
            ));
        }
        return Ok(());
    }

    // ZIP, TAR, TAR.GZ via bsdtar with pre-extraction Zip Slip verification.
    let entries = list_entries_tar(file_path)
        .await
        .map_err(|e| ("extract_failed".to_string(), e))?;
    for entry in &entries {
        if !is_safe_archive_entry(entry) {
            return Err((
                "unsafe_path".to_string(),
                format!("Blocked unsafe archive entry path: {entry}"),
            ));
        }
    }

    if entries.is_empty() {
        return Ok(());
    }

    let output = tokio::process::Command::new("tar")
        .arg("-xf")
        .arg(file_path)
        .arg("-C")
        .arg(staging_dir)
        .output()
        .await
        .map_err(|e| ("tool_missing".to_string(), format!("Failed to spawn tar: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err((
            "extract_failed".to_string(),
            if stderr.is_empty() {
                format!("Extraction failed with code {:?}", output.status.code())
            } else {
                stderr
            },
        ));
    }

    Ok(())
}

pub async fn auto_extract_archive(file_path: &str, output_folder: Option<&str>) -> Result<String, String> {
    let outcome = extract_archive_detailed(file_path, output_folder, false).await;
    if outcome.success {
        Ok(outcome.message)
    } else {
        Err(outcome.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_slip_guard_rejects_traversal_and_absolute_paths() {
        assert!(is_safe_archive_entry("folder/file.txt"));
        assert!(is_safe_archive_entry("./nested/a.bin"));
        assert!(!is_safe_archive_entry("../evil.txt"));
        assert!(!is_safe_archive_entry("safe/../../evil.txt"));
        assert!(!is_safe_archive_entry("/etc/passwd"));
        assert!(!is_safe_archive_entry(r"C:\Windows\System32\evil.dll"));
        assert!(!is_safe_archive_entry(r"\\server\share\x.bin"));
    }

    #[tokio::test]
    async fn extracts_tar_targz_zip_and_7z_into_brand_new_directory_and_handles_corrupt() {
        let root = std::env::temp_dir().join(format!(
            "foxloader-extract-test-{}-{}",
            std::process::id(),
            EXTRACT_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("hello.txt"), b"foxloader-payload").unwrap();

        // 1. TAR into non-existent destination (R12).
        let tar_path = root.join("sample.tar");
        let st = tokio::process::Command::new("tar")
            .args(["-cf"])
            .arg(&tar_path)
            .args(["-C"])
            .arg(&src_dir)
            .arg("hello.txt")
            .status()
            .await
            .unwrap();
        assert!(st.success());
        let tar_dest = root.join("new_tar_dest/nested");
        let res = extract_archive_detailed(tar_path.to_str().unwrap(), Some(tar_dest.to_str().unwrap()), false).await;
        assert!(res.success, "tar extract failed: {}", res.message);
        assert_eq!(std::fs::read(tar_dest.join("hello.txt")).unwrap(), b"foxloader-payload");

        // Conflict check when overwrite=false vs overwrite=true.
        let conflict = extract_archive_detailed(tar_path.to_str().unwrap(), Some(tar_dest.to_str().unwrap()), false).await;
        assert!(!conflict.success);
        assert_eq!(conflict.code, "destination_conflict");
        let overwritten = extract_archive_detailed(tar_path.to_str().unwrap(), Some(tar_dest.to_str().unwrap()), true).await;
        assert!(overwritten.success);

        // 2. TAR.GZ into non-existent destination.
        let tgz_path = root.join("sample.tar.gz");
        let st = tokio::process::Command::new("tar")
            .args(["-czf"])
            .arg(&tgz_path)
            .args(["-C"])
            .arg(&src_dir)
            .arg("hello.txt")
            .status()
            .await
            .unwrap();
        assert!(st.success());
        let tgz_dest = root.join("new_tgz_dest");
        let res = extract_archive_detailed(tgz_path.to_str().unwrap(), Some(tgz_dest.to_str().unwrap()), false).await;
        assert!(res.success, "tar.gz extract failed: {}", res.message);
        assert_eq!(std::fs::read(tgz_dest.join("hello.txt")).unwrap(), b"foxloader-payload");

        // 3. ZIP into non-existent destination.
        let zip_path = root.join("sample.zip");
        let st = tokio::process::Command::new("tar")
            .args(["-a", "-cf"])
            .arg(&zip_path)
            .args(["-C"])
            .arg(&src_dir)
            .arg("hello.txt")
            .status()
            .await
            .unwrap();
        assert!(st.success());
        let zip_dest = root.join("new_zip_dest");
        let res = extract_archive_detailed(zip_path.to_str().unwrap(), Some(zip_dest.to_str().unwrap()), false).await;
        assert!(res.success, "zip extract failed: {}", res.message);
        assert_eq!(std::fs::read(zip_dest.join("hello.txt")).unwrap(), b"foxloader-payload");

        // 4. 7z (when 7z.exe is present on host).
        if let Some(seven_zip) = find_seven_zip_exe() {
            let sz_path = root.join("sample.7z");
            let st = tokio::process::Command::new(&seven_zip)
                .arg("a")
                .arg(&sz_path)
                .arg(src_dir.join("hello.txt"))
                .status()
                .await
                .unwrap();
            assert!(st.success());
            let sz_dest = root.join("new_7z_dest");
            let res = extract_archive_detailed(sz_path.to_str().unwrap(), Some(sz_dest.to_str().unwrap()), false).await;
            assert!(res.success, "7z extract failed: {}", res.message);
            assert_eq!(std::fs::read(sz_dest.join("hello.txt")).unwrap(), b"foxloader-payload");
        }

        // 5. RAR5 (when WinRAR Rar.exe is present on host).
        let rar_exe = PathBuf::from(r"C:\Program Files\WinRAR\Rar.exe");
        if rar_exe.is_file() {
            let rar_path = root.join("sample.rar");
            let st = tokio::process::Command::new(&rar_exe)
                .args(["a", "-ma5", "-ep1", "-idq"])
                .arg(&rar_path)
                .arg(src_dir.join("hello.txt"))
                .status()
                .await
                .unwrap();
            assert!(st.success(), "WinRAR failed creating RAR5 fixture");
            let rar_dest = root.join("new_rar5_dest/nested");
            let res = extract_archive_detailed(rar_path.to_str().unwrap(), Some(rar_dest.to_str().unwrap()), false).await;
            assert!(res.success, "RAR5 extract failed: {}", res.message);
            assert_eq!(res.format.as_deref(), Some("rar"));
            assert_eq!(std::fs::read(rar_dest.join("hello.txt")).unwrap(), b"foxloader-payload");
        }

        // 6. Corrupt archive fails cleanly, cleans staging dir, and preserves original file.
        let bad_zip = root.join("corrupt.zip");
        std::fs::write(&bad_zip, b"not-a-valid-zip-file").unwrap();
        let bad_dest = root.join("bad_dest");
        let bad_res = extract_archive_detailed(bad_zip.to_str().unwrap(), Some(bad_dest.to_str().unwrap()), false).await;
        assert!(!bad_res.success);
        assert!(bad_zip.exists(), "Original archive must stay untouched on extraction failure");
        let leftover_tmp = std::fs::read_dir(&bad_dest)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".foxloader-extract-"));
        assert!(!leftover_tmp, "Staging directory must be cleaned on failure");

        let _ = std::fs::remove_dir_all(&root);
    }
}
