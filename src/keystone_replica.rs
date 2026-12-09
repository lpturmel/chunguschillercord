//! /keys readers are pre-created before periodic sync. No request acquires the sync mutex.
use crate::{
    database::BotDatabase,
    error::{Error, Result},
};
use chrono::Utc;
use std::{
    ops::Deref,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tracing::{info, warn};
pub(crate) const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const MAX_REPLICA_LAG: i64 = 90;
const WATCHDOG: Duration = Duration::from_secs(20);
const READERS: usize = 3;
#[derive(Clone, Debug, Default)]
pub(crate) struct Health {
    pub last_success_at: Option<i64>,
    pub operation_started_at: Option<Instant>,
    pub stalled: bool,
    pub failures: u32,
    pub no_change_successes: u64,
    pub wal_bytes: u64,
}
impl Health {
    pub fn fresh_at(&self, now: i64) -> bool {
        self.last_success_at
            .is_some_and(|at| at <= now + 5 && now - at <= MAX_REPLICA_LAG)
    }
    fn completed(&mut self, now: i64, changed: bool) {
        self.last_success_at = Some(now);
        self.operation_started_at = None;
        self.stalled = false;
        self.failures = 0;
        if !changed {
            self.no_change_successes += 1;
        }
    }
}
pub(crate) struct Replica {
    readers: Mutex<Vec<turso::Connection>>,
    health: Mutex<Health>,
    stop: AtomicBool,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}
pub(crate) struct Lease {
    connection: Option<turso::Connection>,
    pool: Arc<Replica>,
}
impl Deref for Lease {
    type Target = turso::Connection;
    fn deref(&self) -> &Self::Target {
        self.connection.as_ref().unwrap()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            self.pool.readers.lock().unwrap().push(connection);
        }
    }
}
impl Replica {
    pub async fn create(database: &BotDatabase) -> Result<Arc<Self>> {
        let mut readers = Vec::new();
        for _ in 0..READERS {
            let conn = database.connect().await?;
            conn.execute("PRAGMA query_only=1", ()).await?;
            readers.push(conn);
        }
        let last_success_at = database.last_pull_time().await?;
        Ok(Arc::new(Self {
            readers: Mutex::new(readers),
            health: Mutex::new(Health {
                last_success_at,
                ..Health::default()
            }),
            stop: AtomicBool::new(false),
            worker: Mutex::new(None),
        }))
    }
    pub fn lease(self: &Arc<Self>) -> Result<Lease> {
        let connection =
            self.readers.lock().unwrap().pop().ok_or_else(|| {
                Error::Config("Keystones: local readers busy; retry shortly".into())
            })?;
        Ok(Lease {
            connection: Some(connection),
            pool: self.clone(),
        })
    }
    pub fn health(&self) -> Health {
        self.health.lock().unwrap().clone()
    }
    pub fn require_fresh(&self) -> Result<Health> {
        let health = self.health();
        if !health.fresh_at(Utc::now().timestamp()) {
            return Err(Error::Config("Keystones: local replica refresh is stale or still initializing; snapshots withheld".into()));
        }
        Ok(health)
    }
    pub fn start(self: &Arc<Self>, database: BotDatabase) {
        let mut worker = self.worker.lock().unwrap();
        if worker.is_some() {
            return;
        }
        let weak = Arc::downgrade(self);
        *worker = Some(tokio::spawn(run(weak, database)));
    }
    pub async fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let handle = self.worker.lock().unwrap().take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }
    #[cfg(test)]
    pub fn set_success(&self, at: i64) {
        self.health.lock().unwrap().last_success_at = Some(at);
    }
}
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((5u64.saturating_mul(1u64 << failures.min(5))).min(120))
}
async fn run(weak: Weak<Replica>, database: BotDatabase) {
    loop {
        let Some(replica) = weak.upgrade() else {
            break;
        };
        if replica.stop.load(Ordering::SeqCst) {
            break;
        }
        // Existing writers keep their acknowledgement semantics. Never queue a second sync
        // behind a currently active writer/sync operation.
        let delay = if let Some(_guard) = database.try_lock() {
            replica.health.lock().unwrap().operation_started_at = Some(Instant::now());
            let future = database.refresh_replica();
            tokio::pin!(future);
            let result = tokio::select! {result=&mut future=>result,_=tokio::time::sleep(WATCHDOG)=>{
             replica.health.lock().unwrap().stalled=true;
             warn!("Keystone replica pull exceeded watchdog; retaining the single in-flight operation, not cancelling or retrying it");
             future.await
            }};
            match result {
                Ok(changed) => {
                    replica
                        .health
                        .lock()
                        .unwrap()
                        .completed(Utc::now().timestamp(), changed);
                    info!(changed, "Keystone periodic replica pull completed");
                    // Only the sync owner asks SDK stats/checkpoints; requests read cached health.
                    if let Ok(wal) = database.replica_wal_bytes().await {
                        replica.health.lock().unwrap().wal_bytes = wal;
                        if wal > 8 * 1024 * 1024 && replica.readers.lock().unwrap().len() == READERS
                            && database.checkpoint_replica().await.is_err() {
                                warn!(
                                    "Keystone replica checkpoint deferred; no cached health or snapshot data is presented as newer"
                                );
                            }
                    }
                    REFRESH_INTERVAL
                }
                Err(_) => {
                    let mut health = replica.health.lock().unwrap();
                    health.operation_started_at = None;
                    health.failures = health.failures.saturating_add(1);
                    warn!(
                        failures = health.failures,
                        "Keystone replica refresh failed; existing refresh age remains unchanged"
                    );
                    retry_delay(health.failures)
                }
            }
        } else {
            REFRESH_INTERVAL
        };
        // Completion-relative scheduling, with deterministic small jitter; no catch-up bursts.
        let jitter = Duration::from_millis((Utc::now().timestamp().unsigned_abs() % 7) * 100);
        drop(replica);
        let wait = delay + jitter;
        let began = Instant::now();
        while began.elapsed() < wait {
            if weak.upgrade().is_none_or(|r| r.stop.load(Ordering::SeqCst)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}
pub(crate) fn is_busy(error: &Error) -> bool {
    matches!(error, Error::Database(turso::Error::Busy(_)))
        || matches!(error,Error::Database(turso::Error::Error(message)) if message.contains("Database is busy"))
}
pub(crate) async fn read_with_retry<T, F, Fut>(mut read: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    for attempt in 0..4 {
        match read().await {
            Ok(value) => return Ok(value),
            Err(error) if is_busy(&error) && attempt < 3 => {
                tokio::time::sleep(Duration::from_millis(10 * (attempt + 1))).await
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_and_backoff_policy() {
        let mut health = Health::default();
        assert!(!health.fresh_at(1800000000));
        health.completed(1800000000, false);
        assert_eq!(health.no_change_successes, 1);
        assert!(health.fresh_at(1800000090));
        assert!(!health.fresh_at(1800000091));
        assert!(!health.fresh_at(1799999900));
        assert_eq!(retry_delay(20), Duration::from_secs(120));
        health.stalled = true;
        assert!(health.fresh_at(1800000001));
        assert!(!health.fresh_at(1800000091));
    }
    #[tokio::test]
    async fn busy_retries_complete_materialization_without_partial_results() {
        let mut calls = 0;
        let result = read_with_retry(|| {
            calls += 1;
            let call = calls;
            async move {
                let mut partial = vec![1];
                if call < 3 {
                    return Err(Error::Database(turso::Error::Busy(
                        "row extraction during apply".into(),
                    )));
                }
                partial.push(2);
                Ok(partial)
            }
        })
        .await
        .unwrap();
        assert_eq!(result, vec![1, 2]);
        assert_eq!(calls, 3);
        let mut calls = 0;
        let failure = read_with_retry(|| {
            calls += 1;
            async { Err::<(), _>(Error::Database(turso::Error::Busy("busy".into()))) }
        })
        .await;
        assert!(failure.is_err());
        assert_eq!(calls, 4);
    }
    #[tokio::test]
    async fn worker_defers_to_existing_writer_and_stops_without_overlapping_sync() {
        let dir = std::env::temp_dir().join(format!("ccc-refresh-worker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let database = BotDatabase::new_local(&dir.join("fixture.db"))
            .await
            .unwrap();
        let replica = Replica::create(&database).await.unwrap();
        let guard = database.lock().await;
        replica.start(database.clone());
        replica.start(database.clone()); // no second worker
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(replica.health().no_change_successes, 0);
        assert!(replica.health().operation_started_at.is_none());
        assert!(replica.lease().is_ok());
        replica.stop().await;
        drop(guard);
        drop(replica);
        drop(database);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
