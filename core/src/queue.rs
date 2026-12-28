use crate::settings::{QueueConfig, SettingsManager};
use chrono::{Datelike, Duration, Local, NaiveDateTime, Timelike};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone, Debug)]
pub struct QueueState {
    pub is_running: bool,
    pub item_ids: Vec<u64>,
    pub run_id: u64,
    pub had_active_work: bool,
    pub last_power_action_run: Option<u64>,
    pub last_started_window: Option<String>,
    pub last_stopped_window: Option<String>,
}

impl QueueState {
    fn new(is_running: bool) -> Self {
        Self {
            is_running,
            item_ids: Vec::new(),
            run_id: if is_running { 1 } else { 0 },
            had_active_work: false,
            last_power_action_run: None,
            last_started_window: None,
            last_stopped_window: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchedulerAction {
    StartQueue(String),
    StopQueue(String),
}

fn parse_hm(input: &str) -> Option<u32> {
    let (h, m) = input.trim().split_once(':')?;
    let hour: u32 = h.parse().ok()?;
    let minute: u32 = m.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

/// Computes the deterministic active window key for a queue at local time `now`.
/// Supports normal same-day windows, overnight windows crossing midnight, wakeup mid-window,
/// and disables scheduling when `active_days` is empty (Q02).
pub fn active_schedule_window(now: NaiveDateTime, q: &QueueConfig) -> Option<String> {
    if !q.scheduler_enabled || q.active_days.is_empty() {
        return None;
    }

    let now_min = now.hour() * 60 + now.minute();
    let today = now.date();
    let today_wd = today.weekday().number_from_monday() as u8;
    let yesterday = today - Duration::days(1);
    let yesterday_wd = yesterday.weekday().number_from_monday() as u8;

    let start_min = q.start_time.as_deref().and_then(parse_hm);
    let stop_min = q.stop_time.as_deref().and_then(parse_hm);

    match (start_min, stop_min) {
        (Some(start), Some(stop)) if start < stop => {
            if q.active_days.contains(&today_wd) && now_min >= start && now_min < stop {
                Some(format!("{today}:{start:04}-{stop:04}"))
            } else {
                None
            }
        }
        (Some(start), Some(stop)) if start > stop => {
            // Overnight window crossing midnight (e.g., 23:00 -> 04:00).
            if q.active_days.contains(&today_wd) && now_min >= start {
                Some(format!("{today}:{start:04}-{stop:04}"))
            } else if q.active_days.contains(&yesterday_wd) && now_min < stop {
                Some(format!("{yesterday}:{start:04}-{stop:04}"))
            } else {
                None
            }
        }
        (Some(start), Some(stop)) => {
            // Identical start and stop defines an empty window.
            let _ = (start, stop);
            None
        }
        (Some(start), None) => {
            if q.active_days.contains(&today_wd) && now_min >= start {
                Some(format!("{today}:{start:04}-open"))
            } else {
                None
            }
        }
        (None, Some(_)) | (None, None) => None,
    }
}

#[derive(Clone)]
pub struct QueueEngine {
    settings_manager: Arc<SettingsManager>,
    clock: Arc<dyn Fn() -> NaiveDateTime + Send + Sync>,
    power: Arc<dyn Fn(&str) + Send + Sync>,
    // Queue ID -> QueueState
    states: Arc<RwLock<HashMap<String, QueueState>>>,
}

impl QueueEngine {
    pub fn new(settings_manager: Arc<SettingsManager>) -> Self {
        Self {
            settings_manager,
            clock: Arc::new(|| Local::now().naive_local()),
            power: Arc::new(Self::execute_power_action),
            states: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    async fn default_running_for(&self, queue_id: &str) -> bool {
        let settings = self.settings_manager.get().await;
        match settings.queues.iter().find(|q| q.id == queue_id) {
            Some(q) => !q.scheduler_enabled,
            None => false,
        }
    }

    pub async fn add_item_to_queue(&self, queue_id: &str, item_id: u64) {
        if queue_id.is_empty() {
            return;
        }
        let default_running = self.default_running_for(queue_id).await;
        let mut states = self.states.write().await;
        let state = states
            .entry(queue_id.to_string())
            .or_insert_with(|| QueueState::new(default_running));
        if !state.item_ids.contains(&item_id) {
            state.item_ids.push(item_id);
        }
    }

    pub async fn remove_item(&self, item_id: u64) {
        let mut states = self.states.write().await;
        for state in states.values_mut() {
            state.item_ids.retain(|&id| id != item_id);
        }
    }

    pub async fn reorder_queue(&self, queue_id: &str, new_order: Vec<u64>) {
        let default_running = self.default_running_for(queue_id).await;
        let mut states = self.states.write().await;
        let state = states
            .entry(queue_id.to_string())
            .or_insert_with(|| QueueState::new(default_running));
        state.item_ids = new_order;
    }

    /// Persists running/stopped state even when the queue currently has zero items (Q02).
    pub async fn set_queue_running(&self, queue_id: &str, running: bool) {
        let mut states = self.states.write().await;
        let state = states
            .entry(queue_id.to_string())
            .or_insert_with(|| QueueState::new(false));
        if running && !state.is_running {
            state.run_id = state.run_id.saturating_add(1);
            state.had_active_work = false;
        } else if !running {
            state.had_active_work = false;
        }
        state.is_running = running;
    }

    pub async fn is_queue_running(&self, queue_id: &str) -> bool {
        {
            let states = self.states.read().await;
            if let Some(s) = states.get(queue_id) {
                return s.is_running;
            }
        }
        self.default_running_for(queue_id).await
    }

    pub async fn get_queue_items(&self, queue_id: &str) -> Vec<u64> {
        let states = self.states.read().await;
        states
            .get(queue_id)
            .map(|s| s.item_ids.clone())
            .unwrap_or_default()
    }

    pub async fn snapshot_orders(&self) -> HashMap<String, Vec<u64>> {
        let states = self.states.read().await;
        states
            .iter()
            .map(|(k, v)| (k.clone(), v.item_ids.clone()))
            .collect()
    }

    pub async fn remove_queue(&self, queue_id: &str) {
        let mut states = self.states.write().await;
        states.remove(queue_id);
    }

    /// Marks that the current active run of `queue_id` genuinely processed unfinished work.
    pub async fn mark_queue_active_work(&self, queue_id: &str) {
        let mut states = self.states.write().await;
        if let Some(state) = states.get_mut(queue_id) {
            if state.is_running {
                state.had_active_work = true;
            }
        }
    }

    /// Fires the queue finish action at most once per active queue run, and ONLY after an
    /// active->drained transition (never on loaded completed history or repeated idle ticks) (Q03).
    pub async fn try_fire_finish_action(
        &self,
        queue_id: &str,
        stop_on_empty: bool,
        power_action: &str,
    ) -> bool {
        let should_fire = {
            let mut states = self.states.write().await;
            let Some(state) = states.get_mut(queue_id) else {
                return false;
            };
            if !state.is_running || !state.had_active_work {
                return false;
            }
            if state.last_power_action_run == Some(state.run_id) {
                return false;
            }
            state.last_power_action_run = Some(state.run_id);
            state.had_active_work = false;
            if stop_on_empty {
                state.is_running = false;
            }
            power_action != "None" && !power_action.trim().is_empty()
        };

        if should_fire {
            self.request_power_action(power_action);
        }
        should_fire
    }

    /// Evaluates scheduler windows at the injected local clock and returns deduplicated
    /// queue start/stop transitions (Q02).
    pub async fn evaluate_scheduler(&self) -> Vec<SchedulerAction> {
        let now = (self.clock)();
        let settings = self.settings_manager.get().await;
        let mut actions = Vec::new();
        let mut states = self.states.write().await;

        for q in &settings.queues {
            if !q.scheduler_enabled {
                continue;
            }
            let state = states
                .entry(q.id.clone())
                .or_insert_with(|| QueueState::new(false));

            if let Some(window_key) = active_schedule_window(now, q) {
                if state.last_started_window.as_deref() != Some(window_key.as_str()) {
                    state.last_started_window = Some(window_key);
                    if !state.is_running {
                        state.run_id = state.run_id.saturating_add(1);
                        state.had_active_work = false;
                        state.is_running = true;
                    }
                    actions.push(SchedulerAction::StartQueue(q.id.clone()));
                }
            } else {
                // Outside active window: if this queue was started by a window (or is currently running)
                // and has not yet been stopped for that window, stop it once.
                if let Some(started_key) = state.last_started_window.clone() {
                    if state.last_stopped_window.as_deref() != Some(started_key.as_str()) {
                        state.last_stopped_window = Some(started_key);
                        if state.is_running {
                            state.is_running = false;
                            state.had_active_work = false;
                            actions.push(SchedulerAction::StopQueue(q.id.clone()));
                        }
                    }
                }
            }
        }

        actions
    }

    pub async fn check_scheduler_and_dispatch<F, Fut, S, FutS>(&self, start_job: F, pause_job: S)
    where
        F: Fn(u64) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
        S: Fn(u64) -> FutS + Send + Sync + 'static,
        FutS: std::future::Future<Output = ()> + Send + 'static,
    {
        let actions = self.evaluate_scheduler().await;
        let settings = self.settings_manager.get().await;
        for action in actions {
            match action {
                SchedulerAction::StartQueue(queue_id) => {
                    let limit = settings
                        .queues
                        .iter()
                        .find(|q| q.id == queue_id)
                        .map(|q| q.max_concurrent as usize)
                        .unwrap_or(1);
                    let items = self.get_queue_items(&queue_id).await;
                    let take_n = if limit == 0 { items.len() } else { limit };
                    for id in items.into_iter().take(take_n) {
                        start_job(id).await;
                    }
                }
                SchedulerAction::StopQueue(queue_id) => {
                    let items = self.get_queue_items(&queue_id).await;
                    for id in items {
                        pause_job(id).await;
                    }
                }
            }
        }
    }

    pub fn request_power_action(&self, action: &str) {
        (self.power)(action);
    }

    #[cfg(any(test, feature = "test-harness"))]
    pub fn execute_power_action(action: &str) {
        eprintln!("Simulated power action: {action}");
    }

    #[cfg(not(any(test, feature = "test-harness")))]
    pub fn execute_power_action(action: &str) {
        match action {
            "Shutdown" => {
                eprintln!("Executing Scheduled Power Action: Shutdown");
                let _ = std::process::Command::new("shutdown")
                    .args(["/s", "/t", "60", "/c", "FoxLoader completed downloads"])
                    .spawn();
            }
            "Sleep" => {
                eprintln!("Executing Scheduled Power Action: Sleep");
                let _ = std::process::Command::new("rundll32.exe")
                    .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                    .spawn();
            }
            "Hibernate" => {
                eprintln!("Executing Scheduled Power Action: Hibernate");
                let _ = std::process::Command::new("shutdown")
                    .args(["/h"])
                    .spawn();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
