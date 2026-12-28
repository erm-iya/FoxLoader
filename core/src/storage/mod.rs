use std::collections::HashSet;
use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::fs::{File, OpenOptions};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically replaces a JSON file while preserving the previous healthy version in `<path>.bak`.
pub fn atomic_write_file(target: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("state.json");
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!("{file_name}.tmp.{pid}.{seq}"));
    let bak_path = target.with_file_name(format!("{file_name}.bak"));

    {
        let mut tmp_file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)?;
        tmp_file.write_all(contents.as_bytes())?;
        tmp_file.flush()?;
        tmp_file.sync_all()?;
    }

    // Preserve the last known valid file before overwriting it.
    if target.exists() {
        let existing_bytes = std::fs::read(target)?;
        if serde_json::from_slice::<serde_json::Value>(&existing_bytes).is_ok() {
            let bak_tmp = target.with_file_name(format!("{file_name}.bak.tmp.{pid}.{seq}"));
            {
                let mut bak_file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .open(&bak_tmp)?;
                bak_file.write_all(&existing_bytes)?;
                bak_file.flush()?;
                bak_file.sync_all()?;
            }
            if let Err(err) = std::fs::rename(&bak_tmp, &bak_path) {
                let _ = std::fs::remove_file(&bak_tmp);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err);
            }
        }
    }

    if let Err(err) = std::fs::rename(&tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

/// Normalizes a Windows destination key case-insensitively for collision detection.
pub fn normalized_destination_key(save_dir: &Path, file_name: &str) -> String {
    let dir = save_dir
        .to_string_lossy()
        .trim_end_matches(|c| c == '\\' || c == '/')
        .to_lowercase();
    let clean = TransactionalFileSaver::sanitize_filename(file_name).to_lowercase();
    format!("{dir}\\{clean}")
}

/// Reserves a unique final filename that avoids colliding with existing files or active jobs.
pub fn reserve_unique_filename(
    save_dir: &Path,
    desired_name: &str,
    reserved_keys: &HashSet<String>,
) -> String {
    let clean = TransactionalFileSaver::sanitize_filename(desired_name);
    let initial_key = normalized_destination_key(save_dir, &clean);
    if !save_dir.join(&clean).exists() && !reserved_keys.contains(&initial_key) {
        return clean;
    }

    let path = Path::new(&clean);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("downloaded_file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");

    for index in 1..=10_000u32 {
        let candidate = if ext.is_empty() {
            format!("{stem} ({index})")
        } else {
            format!("{stem} ({index}).{ext}")
        };
        let key = normalized_destination_key(save_dir, &candidate);
        if !save_dir.join(&candidate).exists() && !reserved_keys.contains(&key) {
            return candidate;
        }
    }

    format!("{stem}-{}", std::process::id())
}

pub struct TransactionalFileSaver {
    base_dir: PathBuf,
}

impl TransactionalFileSaver {
    pub fn new(base_dir: PathBuf) -> Self {
        Self { base_dir }
    }

    /// Neutralize path traversal sequences and illegal filesystem tokens.
    pub fn sanitize_filename(name: &str) -> String {
        let trimmed = name.trim();
        let basename = Path::new(trimmed)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("downloaded_file");

        let mut clean: String = basename
            .chars()
            .map(|c| match c {
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                c if c.is_control() => '_',
                c => c,
            })
            .collect();

        // Trim trailing dots/spaces because Windows silently strips them during resolution.
        while clean.ends_with('.') || clean.ends_with(' ') {
            clean.pop();
        }

        // Prevent Windows reserved device names from locking filesystem handles.
        let upper = clean.to_uppercase();
        let root_stem = upper.split('.').next().unwrap_or("");
        let reserved = [
            "CON", "PRN", "AUX", "NUL",
            "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
            "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        if reserved.contains(&root_stem) {
            clean = format!("_{clean}");
        }

        if clean.is_empty() || clean == "." || clean == ".." {
            clean = "downloaded_file".to_string();
        }

        clean
    }

    pub fn get_temp_path(&self, file_name: &str) -> PathBuf {
        let clean = Self::sanitize_filename(file_name);
        self.base_dir.join(format!("{clean}.ermiya"))
    }

    /// Per-job scratch path so concurrent or same-name downloads never share partial files.
    pub fn get_temp_path_for_job(&self, job_id: u64, file_name: &str) -> PathBuf {
        let clean = Self::sanitize_filename(file_name);
        self.base_dir.join(format!("{clean}.{job_id}.ermiya"))
    }

    pub fn get_final_path(&self, file_name: &str) -> PathBuf {
        let clean = Self::sanitize_filename(file_name);
        self.base_dir.join(clean)
    }

    pub async fn create_sparse_file(&self, file_name: &str, size: u64) -> std::io::Result<File> {
        let path = self.get_temp_path(file_name);
        self.open_sparse_at(&path, size, false).await
    }

    pub async fn create_sparse_file_for_job(
        &self,
        job_id: u64,
        file_name: &str,
        size: u64,
        fresh_start: bool,
    ) -> std::io::Result<File> {
        let path = self.get_temp_path_for_job(job_id, file_name);
        self.open_sparse_at(&path, size, fresh_start).await
    }

    async fn open_sparse_at(
        &self,
        path: &Path,
        size: u64,
        truncate: bool,
    ) -> std::io::Result<File> {
        tokio::fs::create_dir_all(&self.base_dir).await?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(path)
            .await?;

        if size > 0 {
            let metadata = file.metadata().await?;
            if truncate || metadata.len() < size {
                file.set_len(size).await?;
            }
        }
        Ok(file)
    }

    pub async fn commit_file(
        &self,
        file_name: &str,
        last_modified_rfc2822: Option<&str>,
    ) -> std::io::Result<()> {
        let temp_path = self.get_temp_path(file_name);
        let final_path = self.get_final_path(file_name);
        self.commit_paths(&temp_path, &final_path, last_modified_rfc2822)
            .await
    }

    pub async fn commit_file_for_job(
        &self,
        job_id: u64,
        file_name: &str,
        last_modified_rfc2822: Option<&str>,
    ) -> std::io::Result<()> {
        let temp_path = self.get_temp_path_for_job(job_id, file_name);
        let final_path = self.get_final_path(file_name);
        self.commit_paths(&temp_path, &final_path, last_modified_rfc2822)
            .await
    }

    async fn commit_paths(
        &self,
        temp_path: &Path,
        final_path: &Path,
        last_modified_rfc2822: Option<&str>,
    ) -> std::io::Result<()> {
        if !temp_path.exists() {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("Temporary file missing before commit: {}", temp_path.display()),
            ));
        }

        if final_path.is_dir() {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("Destination path is a directory: {}", final_path.display()),
            ));
        }

        // Refuse to overwrite an existing final file during commit; callers must reserve unique names.
        if final_path.exists() {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("Destination file already exists: {}", final_path.display()),
            ));
        }

        tokio::fs::rename(temp_path, final_path).await?;

        if let Some(lm_str) = last_modified_rfc2822 {
            if let Ok(system_time) = httpdate::parse_http_date(lm_str) {
                let file_time = filetime::FileTime::from_system_time(system_time);
                let _ = filetime::set_file_times(final_path, file_time, file_time);
            }
        }
        Ok(())
    }

    pub async fn delete_temp_file_for_job(&self, job_id: u64, file_name: &str) -> std::io::Result<()> {
        let temp_path = self.get_temp_path_for_job(job_id, file_name);
        match tokio::fs::remove_file(&temp_path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn delete_final_file(&self, file_name: &str) -> std::io::Result<()> {
        let final_path = self.get_final_path(file_name);
        match tokio::fs::remove_file(&final_path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub async fn delete_file(&self, file_name: &str) -> std::io::Result<()> {
        let temp_path = self.get_temp_path(file_name);
        if let Err(e) = tokio::fs::remove_file(&temp_path).await {
            if e.kind() != ErrorKind::NotFound {
                return Err(e);
            }
        }
        self.delete_final_file(file_name).await
    }
}
