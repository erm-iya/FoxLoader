use ermiya_core::job::{ChunkStatus, JobStatus};
use ermiya_core::manager::{BatchInteractiveReq, InteractiveReq};
use ermiya_core::settings::AppSettings;
use serde_json::{Value, from_value, to_value};

fn fixtures() -> Value {
    serde_json::from_str(include_str!("../../tests/contracts.json")).unwrap()
}

#[test]
fn interactive_requests_preserve_the_desktop_wire_format() {
    let data = fixtures();
    let single: InteractiveReq = from_value(data["interactive"].clone()).unwrap();
    let batch: BatchInteractiveReq = from_value(data["batch"].clone()).unwrap();
    assert_eq!(to_value(single).unwrap(), data["interactive"]);
    assert_eq!(to_value(batch).unwrap(), data["batch"]);
}

#[test]
fn status_keeps_unknown_size_and_chunk_offsets() {
    let job = JobStatus {
        id: 42,
        url: "http://127.0.0.1/demo.tar".into(),
        file_name: "demo.tar".into(),
        save_path: "fixture".into(),
        queue: "night".into(),
        total_size: None,
        downloaded: 512,
        status_text: "Paused".into(),
        chunks: vec![ChunkStatus {
            start: 0,
            end: 1023,
            downloaded: 512,
        }],
    };
    assert_eq!(to_value([job]).unwrap(), fixtures()["status"]);
}

#[test]
fn settings_match_desktop_queue_and_speed_units() {
    let values = fixtures()["settings"].clone();
    let settings: AppSettings = from_value(values.clone()).unwrap();
    assert_eq!(settings.port, 19031);
    assert_eq!(settings.speed_limiter.global_speed_limit, 1024);
    assert_eq!(settings.queues[0].max_concurrent, 1);
    let actual = to_value(settings).unwrap();
    for (key, value) in values.as_object().unwrap() {
        assert_eq!(&actual[key], value, "{key}");
    }
}
