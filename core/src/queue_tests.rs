use super::*;
use crate::settings::AppSettings;
use std::sync::Mutex;

fn engine_with(active_days: Vec<u8>, start: Option<&str>, stop: Option<&str>) -> QueueEngine {
    let mut settings = AppSettings::default();
    settings.queues.truncate(1);
    let queue = &mut settings.queues[0];
    queue.scheduler_enabled = true;
    queue.active_days = active_days;
    queue.start_time = start.map(Into::into);
    queue.stop_time = stop.map(Into::into);
    queue.max_concurrent = 1;
    queue.stop_on_empty = false;
    queue.power_action_on_finish = "Sleep".into();
    QueueEngine::new(Arc::new(SettingsManager::in_memory(settings)))
}

fn engine() -> QueueEngine {
    engine_with(vec![1], Some("02:00"), Some("07:00"))
}

#[tokio::test]
async fn scheduler_obeys_injected_local_day_and_minute() {
    let mut queue = engine();
    queue.add_item_to_queue("main", 42).await;
    queue.set_queue_running("main", false).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    for (time, running) in [
        ("2026-12-27T02:00:00", false),
        ("2026-12-28T01:59:59", false),
        ("2026-12-28T02:00:00", true),
        ("2026-12-28T07:00:00", false),
    ] {
        let instant: NaiveDateTime = time.parse().unwrap();
        queue.clock = Arc::new(move || instant);
        let start = events.clone();
        let stop = events.clone();
        queue
            .check_scheduler_and_dispatch(
                move |id| {
                    start.lock().unwrap().push((id, "start"));
                    std::future::ready(())
                },
                move |id| {
                    stop.lock().unwrap().push((id, "stop"));
                    std::future::ready(())
                },
            )
            .await;
        assert_eq!(queue.is_queue_running("main").await, running, "{time}");
    }
    assert_eq!(*events.lock().unwrap(), [(42, "start"), (42, "stop")]);
}

#[tokio::test]
async fn scheduler_handles_overnight_crossing_midnight_wakeup_and_dedup() {
    // Active Monday (1) 23:00 -> Tuesday 04:00.
    let mut queue = engine_with(vec![1], Some("23:00"), Some("04:00"));
    queue.add_item_to_queue("main", 10).await;
    queue.add_item_to_queue("main", 11).await;

    // Wakeup mid-window after midnight on Tuesday 01:30 -> should start once, respecting max_concurrent=1.
    let wakeup: NaiveDateTime = "2026-12-29T01:30:00".parse().unwrap();
    queue.clock = Arc::new(move || wakeup);
    let actions = queue.evaluate_scheduler().await;
    assert_eq!(actions, [SchedulerAction::StartQueue("main".into())]);
    assert!(queue.is_queue_running("main").await);

    // Repeating inside the same window must not re-fire start.
    let later: NaiveDateTime = "2026-12-29T02:00:00".parse().unwrap();
    queue.clock = Arc::new(move || later);
    assert!(queue.evaluate_scheduler().await.is_empty());

    // Manual stop inside the same window must not be overridden by scheduler.
    queue.set_queue_running("main", false).await;
    let still_inside: NaiveDateTime = "2026-12-29T03:00:00".parse().unwrap();
    queue.clock = Arc::new(move || still_inside);
    assert!(queue.evaluate_scheduler().await.is_empty());
    assert!(!queue.is_queue_running("main").await);

    // After 04:00 window closes cleanly without extra stop since already stopped.
    let after_stop: NaiveDateTime = "2026-12-29T04:05:00".parse().unwrap();
    queue.clock = Arc::new(move || after_stop);
    assert!(queue.evaluate_scheduler().await.is_empty());
}

#[tokio::test]
async fn scheduler_with_empty_active_days_never_starts_and_empty_queue_persists_stop() {
    let mut queue = engine_with(vec![], Some("02:00"), Some("07:00"));
    let t: NaiveDateTime = "2026-12-28T02:00:00".parse().unwrap();
    queue.clock = Arc::new(move || t);
    assert!(queue.evaluate_scheduler().await.is_empty());
    assert!(!queue.is_queue_running("main").await);

    // Stopping an empty non-scheduled queue persists its stopped state (Q02).
    let settings = AppSettings::default();
    let plain = QueueEngine::new(Arc::new(SettingsManager::in_memory(settings)));
    plain.set_queue_running("main", false).await;
    assert!(!plain.is_queue_running("main").await);
    plain.add_item_to_queue("main", 99).await;
    assert!(!plain.is_queue_running("main").await);
}

#[tokio::test]
async fn power_action_fires_once_only_after_active_work_drains() {
    let mut queue = engine();
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    queue.power = Arc::new(move |action| captured.lock().unwrap().push(action.to_owned()));

    // Loaded completed history without active work must NEVER fire power action (Q03).
    queue.set_queue_running("main", true).await;
    assert!(!queue.try_fire_finish_action("main", false, "Sleep").await);
    assert!(events.lock().unwrap().is_empty());

    // Active work completes -> fires EXACTLY ONCE even with stop_on_empty=false!
    queue.mark_queue_active_work("main").await;
    assert!(queue.try_fire_finish_action("main", false, "Sleep").await);
    assert!(!queue.try_fire_finish_action("main", false, "Sleep").await);
    assert!(!queue.try_fire_finish_action("main", false, "Sleep").await);
    assert_eq!(*events.lock().unwrap(), ["Sleep"]);
}

#[test]
fn power_executor_records_without_spawning() {
    let mut queue = engine();
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    queue.power = Arc::new(move |action| captured.lock().unwrap().push(action.to_owned()));
    for action in ["Shutdown", "Sleep", "Hibernate"] {
        queue.request_power_action(action);
    }
    assert_eq!(*events.lock().unwrap(), ["Shutdown", "Sleep", "Hibernate"]);
}

#[tokio::test]
async fn queue_membership_is_unique_and_removable() {
    let queue = engine();
    for id in [42, 7, 42] {
        queue.add_item_to_queue("main", id).await;
    }
    assert_eq!(queue.get_queue_items("main").await, [42, 7]);
    queue.remove_item(42).await;
    assert_eq!(queue.get_queue_items("main").await, [7]);
}
