use ermiya_core::owner::ProfileOwnerGuard;
use ermiya_core::storage::{
    atomic_write_file, normalized_destination_key, reserve_unique_filename, TransactionalFileSaver,
};
use std::collections::HashSet;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

struct Sandbox(PathBuf);

impl Sandbox {
    fn create(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!("foxloader-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            assert!(std::thread::panicking(), "sandbox cleanup: {error}");
        }
    }
}

#[tokio::test]
async fn committed_bytes_match_source() {
    let root = Sandbox::create("commit");
    let store = TransactionalFileSaver::new(root.0.clone());
    let data = b"nonzero\x00binary\xff";
    let mut file = store
        .create_sparse_file("test.bin", data.len() as u64)
        .await
        .unwrap();
    file.write_all(data).await.unwrap();
    file.flush().await.unwrap();
    drop(file);
    store.commit_file("test.bin", None).await.unwrap();
    assert_eq!(
        std::fs::read(store.get_final_path("test.bin")).unwrap(),
        data
    );
    assert!(!store.get_temp_path("test.bin").exists());
}

#[tokio::test]
async fn failed_rename_preserves_partial_data() {
    let root = Sandbox::create("rename");
    let store = TransactionalFileSaver::new(root.0.clone());
    std::fs::create_dir(store.get_final_path("busy.bin")).unwrap();
    let part = store.get_temp_path("busy.bin");
    std::fs::write(&part, b"pending").unwrap();
    assert!(store.commit_file("busy.bin", None).await.is_err());
    assert_eq!(std::fs::read(part).unwrap(), b"pending");
}

#[tokio::test]
async fn r01_commit_for_job_rejects_directory_and_missing_temp() {
    let root = Sandbox::create("r01-job");
    let store = TransactionalFileSaver::new(root.0.clone());
    std::fs::create_dir(store.get_final_path("dir.bin")).unwrap();
    let temp = store.get_temp_path_for_job(7, "dir.bin");
    std::fs::write(&temp, b"partial-bytes").unwrap();

    assert!(store.commit_file_for_job(7, "dir.bin", None).await.is_err());
    assert_eq!(std::fs::read(&temp).unwrap(), b"partial-bytes");
    assert!(store.commit_file_for_job(99, "missing.bin", None).await.is_err());
}

#[tokio::test]
async fn c05_unique_temp_and_case_insensitive_destination_reservation() {
    let root = Sandbox::create("c05-reserve");
    let store = TransactionalFileSaver::new(root.0.clone());
    assert_ne!(
        store.get_temp_path_for_job(1, "same.bin"),
        store.get_temp_path_for_job(2, "same.bin")
    );

    // Fresh start must truncate stale data left at the same job temp path.
    let stale_temp = store.get_temp_path_for_job(5, "fresh.bin");
    std::fs::write(&stale_temp, vec![0xAA; 4096]).unwrap();
    let mut f = store
        .create_sparse_file_for_job(5, "fresh.bin", 64, true)
        .await
        .unwrap();
    f.flush().await.unwrap();
    drop(f);
    assert_eq!(std::fs::metadata(&stale_temp).unwrap().len(), 64);

    let mut reserved = HashSet::new();
    let first = reserve_unique_filename(&root.0, "Report.PDF", &reserved);
    assert_eq!(first, "Report.PDF");
    reserved.insert(normalized_destination_key(&root.0, &first));
    let second = reserve_unique_filename(&root.0, "report.pdf", &reserved);
    assert_eq!(second, "report (1).pdf");
}

#[test]
fn r05_atomic_write_keeps_previous_valid_backup() {
    let root = Sandbox::create("r05-atomic");
    let target = root.0.join("database.json");
    let bak = root.0.join("database.json.bak");

    let v1 = r#"{"schema_version":1,"revision":1,"next_id":2,"items":[]}"#;
    let v2 = r#"{"schema_version":1,"revision":2,"next_id":3,"items":[{"id":2}]}"#;
    atomic_write_file(&target, v1).unwrap();
    atomic_write_file(&target, v2).unwrap();

    assert_eq!(std::fs::read_to_string(&target).unwrap(), v2);
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), v1);
}

#[test]
fn r08_profile_owner_lock_rejects_second_owner() {
    let root = Sandbox::create("r08-lock");
    let first = ProfileOwnerGuard::acquire(&root.0, 0).unwrap();
    first.update_port(12345).unwrap();
    let meta = ProfileOwnerGuard::read_owner(&root.0).unwrap();
    assert_eq!(meta.port, 12345);
    assert!(ProfileOwnerGuard::acquire(&root.0, 0).is_err());
    drop(first);
    assert!(ProfileOwnerGuard::read_owner(&root.0).is_none());
}
