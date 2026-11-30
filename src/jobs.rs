//! Background job registry for long-running operations (ISO import/extraction, bootloader
//! downloads, ...). Jobs report byte-level progress through lock-free atomics; a lightweight
//! per-job ticker streams snapshots to every Web UI over the WebSocket so progress bars stay
//! smooth and survive page reloads.

use crate::protocols::iso_reader::ProgressSink;
use crate::state::{AppState, WsBroadcastMsg};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// How many finished jobs are kept for `/api/jobs` history.
const MAX_FINISHED_JOBS: usize = 25;
/// Progress push interval while a job is running.
const TICK: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Done,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSnapshot {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub state: JobState,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub done_items: u64,
    pub total_items: u64,
    /// Item currently being processed (e.g. the file being extracted).
    pub current: String,
    /// Smoothed instantaneous throughput in bytes/sec.
    pub rate_bps: u64,
    pub elapsed_ms: u64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub result: Option<serde_json::Value>,
}

struct Outcome {
    state: JobState,
    error: Option<String>,
    result: Option<serde_json::Value>,
    finished_at: DateTime<Utc>,
    elapsed_ms: u64,
}

pub struct Job {
    pub id: String,
    pub kind: String,
    pub title: String,
    started_at: DateTime<Utc>,
    started: Instant,
    done_bytes: AtomicU64,
    total_bytes: AtomicU64,
    done_items: AtomicU64,
    total_items: AtomicU64,
    rate_bps: AtomicU64,
    cancel: AtomicBool,
    current: Mutex<String>,
    outcome: Mutex<Option<Outcome>>,
}

impl Job {
    fn new(kind: &str, title: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind: kind.to_string(),
            title,
            started_at: Utc::now(),
            started: Instant::now(),
            done_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            done_items: AtomicU64::new(0),
            total_items: AtomicU64::new(0),
            rate_bps: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            current: Mutex::new(String::new()),
            outcome: Mutex::new(None),
        }
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.outcome.lock().map(|o| o.is_some()).unwrap_or(true)
    }

    pub fn snapshot(&self) -> JobSnapshot {
        let outcome = self.outcome.lock().ok();
        let (state, error, result, finished_at, elapsed_ms) = match outcome.as_deref() {
            Some(Some(o)) => (
                o.state,
                o.error.clone(),
                o.result.clone(),
                Some(o.finished_at),
                o.elapsed_ms,
            ),
            _ => (
                JobState::Running,
                None,
                None,
                None,
                self.started.elapsed().as_millis() as u64,
            ),
        };
        JobSnapshot {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            state,
            done_bytes: self.done_bytes.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            done_items: self.done_items.load(Ordering::Relaxed),
            total_items: self.total_items.load(Ordering::Relaxed),
            current: self.current.lock().map(|c| c.clone()).unwrap_or_default(),
            rate_bps: if state == JobState::Running {
                self.rate_bps.load(Ordering::Relaxed)
            } else {
                0
            },
            elapsed_ms,
            started_at: self.started_at,
            finished_at,
            error,
            result,
        }
    }

    fn finish(&self, state: JobState, error: Option<String>, result: Option<serde_json::Value>) {
        if let Ok(mut o) = self.outcome.lock() {
            *o = Some(Outcome {
                state,
                error,
                result,
                finished_at: Utc::now(),
                elapsed_ms: self.started.elapsed().as_millis() as u64,
            });
        }
    }
}

impl ProgressSink for Job {
    fn set_total(&self, bytes: u64, items: u64) {
        self.total_bytes.store(bytes, Ordering::Relaxed);
        self.total_items.store(items, Ordering::Relaxed);
    }

    fn begin_item(&self, name: &str) {
        if let Ok(mut c) = self.current.lock() {
            c.clear();
            c.push_str(name);
        }
    }

    fn add_bytes(&self, n: u64) {
        self.done_bytes.fetch_add(n, Ordering::Relaxed);
    }

    fn finish_item(&self) {
        self.done_items.fetch_add(1, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub struct JobRegistry {
    jobs: RwLock<VecDeque<Arc<Job>>>,
}

impl JobRegistry {
    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs
            .read()
            .ok()?
            .iter()
            .find(|j| j.id == id)
            .cloned()
    }

    /// Newest first.
    pub fn list(&self) -> Vec<JobSnapshot> {
        self.jobs
            .read()
            .map(|j| j.iter().rev().map(|job| job.snapshot()).collect())
            .unwrap_or_default()
    }

    fn insert(&self, job: Arc<Job>) {
        if let Ok(mut jobs) = self.jobs.write() {
            jobs.push_back(job);
            // Trim finished jobs beyond the history limit (running jobs are never evicted).
            let finished = jobs.iter().filter(|j| j.is_finished()).count();
            if finished > MAX_FINISHED_JOBS {
                let mut to_drop = finished - MAX_FINISHED_JOBS;
                jobs.retain(|j| {
                    if to_drop > 0 && j.is_finished() {
                        to_drop -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
        }
    }
}

/// Spawns `work` as a tracked background job and returns its initial snapshot immediately.
///
/// `work` receives the job handle (which implements [`ProgressSink`]) and returns a JSON result.
/// Progress is pushed over the WebSocket every 250 ms; completion also emits a telemetry event.
pub fn spawn_job<F, Fut>(state: &Arc<AppState>, kind: &str, title: String, work: F) -> JobSnapshot
where
    F: FnOnce(Arc<Job>) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<serde_json::Value>> + Send + 'static,
{
    let job = Arc::new(Job::new(kind, title));
    state.jobs.insert(job.clone());
    let initial = job.snapshot();
    let _ = state.event_tx.send(WsBroadcastMsg::Job(initial.clone()));

    // Progress ticker: computes a smoothed rate and pushes snapshots while the job runs.
    {
        let job = job.clone();
        let state = state.clone();
        tokio::spawn(async move {
            let mut last_bytes = 0u64;
            let mut last_at = Instant::now();
            let mut ema: f64 = 0.0;
            let mut interval = tokio::time::interval(TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if job.is_finished() {
                    break;
                }
                let now = Instant::now();
                let bytes = job.done_bytes.load(Ordering::Relaxed);
                let dt = now.duration_since(last_at).as_secs_f64().max(0.001);
                let inst = bytes.saturating_sub(last_bytes) as f64 / dt;
                ema = if ema == 0.0 { inst } else { ema * 0.7 + inst * 0.3 };
                job.rate_bps.store(ema as u64, Ordering::Relaxed);
                last_bytes = bytes;
                last_at = now;
                let _ = state.event_tx.send(WsBroadcastMsg::Job(job.snapshot()));
            }
        });
    }

    let job_c = job.clone();
    let state_c = state.clone();
    tokio::spawn(async move {
        let res = work(job_c.clone()).await;
        let cancelled = job_c.is_cancelled();
        let (level, msg) = match res {
            Ok(result) => {
                job_c.finish(JobState::Done, None, Some(result));
                ("info", format!("{} completed", job_c.title))
            }
            Err(_) if cancelled => {
                job_c.finish(JobState::Cancelled, Some("Cancelled by user".to_string()), None);
                ("warn", format!("{} cancelled", job_c.title))
            }
            Err(e) => {
                let err = format!("{:#}", e);
                job_c.finish(JobState::Error, Some(err.clone()), None);
                ("error", format!("{} failed: {}", job_c.title, err))
            }
        };
        let _ = state_c.event_tx.send(WsBroadcastMsg::Job(job_c.snapshot()));
        state_c.emit_event("jobs", level, None, msg).await;
    });

    initial
}
