//! Durable job queue (04a `jobs`, M2a phase 1). Background work is a row in `job`; a runner
//! leases due rows, runs them and records the outcome. A crash or restart loses nothing: open
//! leases are handed back on start (one server per data directory, see `backup::lock_data_dir`)
//! and the job runs again. `generation` grows with each lease, so a worker that lost its lease
//! can never overwrite the newer run. At most one open job exists per `key`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore};

use crate::api::ApiError;
use crate::auth;
use crate::library::LibraryKind;
use crate::server::AppState;
use crate::store::{Store, StoreError};
use symmedia_domain::permissions::Libraries;

/// Jobs running at the same time.
const WORKERS: usize = 4;
/// A lease covers the longest job (a match run over a large library) with room to spare; it
/// only matters for a hung worker, since a restart hands leases back at once.
const LEASE_SECS: i64 = 6 * 3600;
/// Attempts before a job is given up (`dead`) and shown as an error.
const MAX_ATTEMPTS: i64 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: i64,
    pub kind: String,
    pub key: String,
    pub payload: Value,
    pub generation: i64,
    pub attempts: i64,
}

/// Last finished run of a key, for status displays.
#[derive(Clone, Debug, PartialEq)]
pub struct JobOutcome {
    pub state: String,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub updated_at: i64,
}

/// Wait before the next attempt: 30 s, 1, 2, 4 min.
pub fn retry_delay(attempts: i64) -> i64 {
    30 << (attempts - 1).clamp(0, 3)
}

impl Store {
    /// Queues a job unless one with the same key is open; returns the open job's id either way.
    pub fn enqueue_job(
        &self,
        kind: &str,
        key: &str,
        payload: &Value,
        run_after: i64,
    ) -> Result<i64, StoreError> {
        let now = auth::now();
        self.conn().execute(
            "INSERT INTO job (kind, key, payload, run_after, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (key) WHERE state IN ('pending', 'leased') DO NOTHING",
            params![kind, key, payload.to_string(), run_after, now],
        )?;
        Ok(self.conn().query_row(
            "SELECT id FROM job WHERE key = ?1 AND state IN ('pending', 'leased')",
            [key],
            |r| r.get(0),
        )?)
    }

    /// The same for work that has become more than it was: a job that is running already does not
    /// know, so it runs once more when it is done, not before `run_after`.
    pub fn enqueue_job_again(
        &self,
        kind: &str,
        key: &str,
        payload: &Value,
        run_after: i64,
    ) -> Result<i64, StoreError> {
        let id = self.enqueue_job(kind, key, payload, run_after)?;
        self.conn().execute(
            "UPDATE job SET payload = json_set(payload, '$.next_run', ?2)
             WHERE id = ?1 AND state = 'leased'",
            [id, run_after],
        )?;
        Ok(id)
    }

    /// Leases the next due job (pending and due, or leased with an expired lease).
    pub fn claim_job(&self, now: i64) -> Result<Option<Job>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "UPDATE job SET state = 'leased', lease_until = ?1 + ?2,
                    generation = generation + 1, attempts = attempts + 1, updated_at = ?1
                 WHERE id = (SELECT id FROM job
                     WHERE (state = 'pending' AND run_after <= ?1)
                        OR (state = 'leased' AND lease_until < ?1)
                     ORDER BY run_after, id LIMIT 1)
                 RETURNING id, kind, key, payload, generation, attempts",
                params![now, LEASE_SECS],
                |r| {
                    let payload: String = r.get(3)?;
                    Ok(Job {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        key: r.get(2)?,
                        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                        generation: r.get(4)?,
                        attempts: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// Marks the run done, and queues it once more when somebody asked for that meanwhile
    /// ([`Store::enqueue_job_again`]). Returns false if the lease was lost (a newer run owns the
    /// job).
    pub fn finish_job(&self, job: &Job, result: &Value) -> Result<bool, StoreError> {
        let now = auth::now();
        // In one step with the next run: a stop in between would lose it.
        let tx = self.conn().unchecked_transaction()?;
        let next: Option<Option<i64>> = tx
            .query_row(
                "UPDATE job SET state = 'done', result = ?3, last_error = NULL, lease_until = NULL,
                    updated_at = ?4
                 WHERE id = ?1 AND generation = ?2 AND state = 'leased'
                 RETURNING json_extract(payload, '$.next_run')",
                params![job.id, job.generation, result.to_string(), now],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(Some(run_after)) = next {
            let mut payload = job.payload.clone();
            if let Some(fields) = payload.as_object_mut() {
                fields.remove("next_run");
            }
            self.enqueue_job(&job.kind, &job.key, &payload, run_after.max(now))?;
        }
        tx.commit()?;
        Ok(next.is_some())
    }

    /// Records a failed run: back to pending with a delay, or `dead` after the last attempt.
    pub fn fail_job(&self, job: &Job, error: &str, now: i64) -> Result<bool, StoreError> {
        let (state, run_after) = if job.attempts >= MAX_ATTEMPTS {
            ("dead", now)
        } else {
            ("pending", now + retry_delay(job.attempts))
        };
        let changed = self.conn().execute(
            "UPDATE job SET state = ?3, run_after = ?4, last_error = ?5, lease_until = NULL,
                updated_at = ?6
             WHERE id = ?1 AND generation = ?2 AND state = 'leased'",
            params![job.id, job.generation, state, run_after, error, now],
        )?;
        Ok(changed == 1)
    }

    /// Hands back the leases of a previous process; called once when the server starts.
    pub fn release_leases(&self) -> Result<usize, StoreError> {
        Ok(self.conn().execute(
            "UPDATE job SET state = 'pending', lease_until = NULL WHERE state = 'leased'",
            [],
        )?)
    }

    pub fn job_open(&self, key: &str) -> Result<bool, StoreError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM job WHERE key = ?1 AND state IN ('pending', 'leased'))",
            [key],
            |r| r.get(0),
        )?)
    }

    pub fn last_job_outcome(&self, key: &str) -> Result<Option<JobOutcome>, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT state, result, last_error, updated_at FROM job
                 WHERE key = ?1 AND state IN ('done', 'dead') ORDER BY id DESC LIMIT 1",
                [key],
                |r| {
                    let result: Option<String> = r.get(1)?;
                    Ok(JobOutcome {
                        state: r.get(0)?,
                        result: result.and_then(|s| serde_json::from_str(&s).ok()),
                        error: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }
}

/// Runner handle in `AppState`: started on first use inside the tokio runtime.
#[derive(Default)]
pub struct Jobs {
    notify: Notify,
    started: OnceLock<()>,
}

pub fn scan_key(library_id: i64) -> String {
    format!("scan:{library_id}")
}

pub fn match_key(library_id: i64) -> String {
    format!("match:{library_id}")
}

/// Queues a scan of the library (a match run follows it) and wakes the runner. One that waits
/// for its next try starts now: whoever asks may just have connected the disk.
pub fn enqueue_scan(state: &AppState, library_id: i64) -> Result<i64, ApiError> {
    let now = auth::now();
    let id = state
        .with_store(|s| -> Result<i64, StoreError> {
            let id = s.enqueue_job(
                "scan",
                &scan_key(library_id),
                &json!({ "library_id": library_id }),
                now,
            )?;
            s.conn().execute(
                "UPDATE job SET run_after = ?2 WHERE id = ?1 AND state = 'pending' AND run_after > ?2",
                params![id, now],
            )?;
            Ok(id)
        })?
        .map_err(ApiError::internal)?;
    wake(state);
    Ok(id)
}

/// Queues a match run over the library's pending files and wakes the runner.
pub fn enqueue_match(state: &AppState, library_id: i64, again: bool) -> Result<i64, ApiError> {
    let id = state
        .with_store(|s| {
            s.enqueue_job(
                "match",
                &match_key(library_id),
                &json!({ "library_id": library_id, "again": again }),
                auth::now(),
            )
        })?
        .map_err(ApiError::internal)?;
    wake(state);
    Ok(id)
}

/// Queues a job at `at` unless one with its key is open, and wakes the runner. Nothing happens
/// without a data directory (a bare store in tests).
pub fn enqueue(state: &AppState, kind: &str, key: &str, payload: &Value, at: i64) {
    if state.data_dir().is_none() {
        return;
    }
    let queued = state
        .with_store(|s| s.enqueue_job(kind, key, payload, at))
        .map(|r| r.is_ok());
    if matches!(queued, Ok(true)) {
        wake(state);
    }
}

/// Starts the runner if needed (only inside a tokio runtime) and tells it to look for work,
/// from any thread: the download engines have their own.
pub fn wake(state: &AppState) {
    let jobs = state.jobs();
    if tokio::runtime::Handle::try_current().is_ok() {
        jobs.started.get_or_init(|| {
            tokio::spawn(run(state.clone()));
        });
    }
    jobs.notify.notify_one();
}

/// Keeps the runner from starting: the jobs stay as they are queued.
#[cfg(test)]
pub(crate) fn hold(state: &AppState) {
    let _ = state.jobs().started.set(());
}

async fn run(state: AppState) {
    let permits = Arc::new(Semaphore::new(WORKERS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let claimed = state
            .with_store(|s| s.claim_job(auth::now()))
            .ok()
            .and_then(Result::ok)
            .flatten();
        match claimed {
            Some(job) => {
                let state = state.clone();
                tokio::spawn(async move {
                    let outcome = execute(&state, &job).await;
                    let _ = state.with_store(|s| match &outcome {
                        Ok(result) => s.finish_job(&job, result),
                        Err(e) => s.fail_job(&job, e, auth::now()),
                    });
                    if let Err(e) = outcome {
                        let _ = symaira_core_log::default_logger().warn(format!(
                            "job {} ({}) attempt {} failed: {e}",
                            job.id, job.key, job.attempts
                        ));
                    }
                    drop(permit);
                    state.jobs().notify.notify_one();
                });
            }
            None => {
                drop(permit);
                // Delayed retries become due without a wake-up, so look again every few seconds.
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), state.jobs().notify.notified())
                        .await;
            }
        }
    }
}

async fn execute(state: &AppState, job: &Job) -> Result<Value, String> {
    if matches!(
        job.kind.as_str(),
        "artwork" | "artwork_backfill" | "artwork_sweep" | "facts" | "facts_backfill"
    ) {
        let worker = state.clone();
        let (kind, payload) = (job.kind.clone(), job.payload.clone());
        return tokio::task::spawn_blocking(move || {
            crate::artwork::run_job(&worker, &kind, &payload)
                .or_else(|| crate::title_facts::run_job(&worker, &kind, &payload))
                .unwrap_or_else(|| Err(format!("unknown job kind {kind}")))
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    match job.kind.as_str() {
        "search" => {
            let wanted_id = job.payload["wanted_id"]
                .as_i64()
                .ok_or("missing wanted_id")?;
            let worker = state.clone();
            return tokio::task::spawn_blocking(move || {
                crate::upgrades::limit(&worker, wanted_id);
                match crate::indexers::search_wanted(&worker, wanted_id) {
                    Ok(report) => {
                        // Hand the choice over; a failed handover leaves the decision for
                        // the next search and shows in the result.
                        let send = || crate::downloads::send_chosen(&worker, wanted_id, &report.run_id);
                        let mut handed = send();
                        // Nothing to watch right away: a wish that stays takes what any wish takes.
                        if !matches!(handed, Ok(Some(_))) && crate::watch_now::settle(&worker, wanted_id) {
                            handed = send();
                        }
                        // A replacement the server asked for does not wait on the list.
                        crate::upgrades::settle(&worker, wanted_id);
                        Ok(json!({ "search": report, "download": handed.as_ref().ok(), "handover_error": handed.err() }))
                    }
                    // A wish that is no longer monitored ends its search quietly.
                    Err(e) if e.contains("not monitored") => Ok(json!({ "skipped": e })),
                    Err(e) => Err(e),
                }
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        "downloads" => {
            let worker = state.clone();
            return tokio::task::spawn_blocking(move || crate::downloads::poll(&worker))
                .await
                .map_err(|e| e.to_string())?;
        }
        "history_match" => {
            let profile = job.payload["profile_id"]
                .as_i64()
                .ok_or("missing profile_id")?;
            let worker = state.clone();
            return tokio::task::spawn_blocking(move || {
                crate::provider_history::run_lookup(&worker, profile)
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        "markers" => {
            let worker = state.clone();
            return tokio::task::spawn_blocking(move || crate::markers::sweep(&worker))
                .await
                .map_err(|e| e.to_string())?;
        }
        "retention" => {
            let worker = state.clone();
            return tokio::task::spawn_blocking(move || crate::retention::hourly(&worker))
                .await
                .map_err(|e| e.to_string())?;
        }
        "foreign" => {
            let id = job.payload["server_id"]
                .as_i64()
                .ok_or("missing server_id")?;
            let worker = state.clone();
            let result = tokio::task::spawn_blocking(move || crate::foreign::sync(&worker, id))
                .await
                .map_err(|e| e.to_string())?;
            // A removed or disabled source ends its schedule.
            let enabled = state
                .with_store(|s| s.foreign_server(id))
                .ok()
                .and_then(Result::ok)
                .flatten()
                .is_some_and(|f| f.enabled);
            if enabled {
                crate::foreign::enqueue_sync(state, id, crate::foreign::SYNC_INTERVAL);
            }
            return result.or_else(|e| Ok(json!({ "skipped": e })));
        }
        "import" => {
            let download_id = job.payload["download_id"]
                .as_i64()
                .ok_or("missing download_id")?;
            let worker = state.clone();
            let result =
                tokio::task::spawn_blocking(move || crate::import::run(&worker, download_id))
                    .await
                    .map_err(|e| e.to_string())?;
            // Imported episodes get their intro and credits.
            crate::markers::enqueue(state);
            return result;
        }
        "rss" => {
            let worker = state.clone();
            let result = tokio::task::spawn_blocking(move || crate::indexers::rss_sync(&worker))
                .await
                .map_err(|e| e.to_string())?;
            // The next run is queued even after a failure; the job itself never retries.
            crate::indexers::enqueue_rss(state, crate::indexers::RSS_INTERVAL);
            return Ok(result.unwrap_or_else(|e| json!({ "error": e })));
        }
        "quality_upgrade" => {
            let worker = state.clone();
            let result = tokio::task::spawn_blocking(move || crate::upgrades::sweep(&worker)).await;
            // The next tick is queued even after a failure; the job itself never retries.
            crate::upgrades::enqueue(state, crate::upgrades::TICK);
            let result = result.map_err(|e| e.to_string())?;
            return Ok(result.unwrap_or_else(|e| json!({ "error": e })));
        }
        "research" => {
            let worker = state.clone();
            let result = tokio::task::spawn_blocking(move || {
                // Unkept watch-now films that never started go here too (D108).
                crate::watch_now::expire(&worker);
                crate::indexers::research_sweep(&worker)
            })
            .await;
            // The next tick is queued even after a failure or a panic in the sweep; the job
            // itself never retries.
            crate::indexers::enqueue_research(state, crate::indexers::RESEARCH_TICK);
            let result = result.map_err(|e| e.to_string())?;
            return Ok(result.unwrap_or_else(|e| json!({ "error": e })));
        }
        _ => {}
    }
    let library_id = job.payload["library_id"]
        .as_i64()
        .ok_or("missing library_id")?;
    let library = state.db(|s| s.library(library_id, &Libraries::All))?;
    // A removed library ends its jobs quietly.
    let Some(library) = library else {
        return Ok(json!({ "skipped": "library removed" }));
    };
    match job.kind.as_str() {
        "scan" => {
            let report = crate::library::scan(state, &library, state.ffprobe().to_path_buf())
                .await
                .map_err(|e| e.message().to_owned())?;
            enqueue_match(state, library.id, false).map_err(|e| e.message().to_owned())?;
            // Image files next to the media may have come with the new files.
            crate::artwork::enqueue_sweep(state, Some(library.id));
            Ok(json!(report))
        }
        "match" => {
            let again = job.payload["again"].as_bool().unwrap_or(false);
            let kind: LibraryKind = library.kind;
            let worker = state.clone();
            let report = tokio::task::spawn_blocking(move || {
                crate::catalog_api::run_match(&worker, library_id, kind, again)
            })
            .await
            .map_err(|e| e.to_string())?;
            crate::catalog_api::after_match(state);
            let summary = format!(
                "match run for library {library_id}: {} matched, {} unmatched",
                report.matched_files, report.unmatched_files
            );
            match &report.error {
                // Progress is kept; the rest comes with the retry.
                Some(e) => Err(format!("{summary}, stopped: {e}")),
                None => {
                    let _ = symaira_core_log::default_logger().info(summary);
                    Ok(json!(report))
                }
            }
        }
        other => Err(format!("unknown job kind {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn one_open_job_per_key() {
        let (_dir, s) = store();
        let a = s.enqueue_job("scan", "scan:1", &json!({}), 0).unwrap();
        let b = s.enqueue_job("scan", "scan:1", &json!({}), 0).unwrap();
        assert_eq!(a, b);
        let job = s.claim_job(10).unwrap().unwrap();
        assert!(
            s.claim_job(10).unwrap().is_none(),
            "leased job is not handed out twice"
        );
        assert!(s.finish_job(&job, &json!({"ok": true})).unwrap());
        let c = s.enqueue_job("scan", "scan:1", &json!({}), 0).unwrap();
        assert_ne!(a, c, "a finished job does not block a new one");
    }

    /// What a running job does not know yet takes one more run, not two, and none when it had
    /// not begun.
    #[test]
    fn a_job_asked_for_again_while_it_runs_runs_once_more() {
        let (_dir, s) = store();
        let payload = json!({"wanted_id": 1});
        let ask = || {
            s.enqueue_job_again("search", "search:1", &payload, 0)
                .unwrap()
        };
        let first = ask();
        assert_eq!(ask(), first);
        let far = auth::now() + 10;
        for runs in [true, true, false] {
            let Some(job) = s.claim_job(far).unwrap() else {
                assert!(!runs);
                continue;
            };
            assert!(runs);
            assert_eq!(job.payload, payload);
            if job.id == first {
                assert_eq!((ask(), ask()), (first, first));
            }
            assert!(s.claim_job(far).unwrap().is_none());
            assert!(s.finish_job(&job, &json!({})).unwrap());
        }
        // A match run has a field of its own called "again".
        let own = json!({ "library_id": 1, "again": true });
        s.enqueue_job("match", "match:1", &own, 0).unwrap();
        let job = s.claim_job(far).unwrap().unwrap();
        assert!(s.finish_job(&job, &json!({})).unwrap());
        assert!(!s.job_open("match:1").unwrap());
        // When the next run cannot be queued, this one is not done either.
        ask();
        let job = s.claim_job(far).unwrap().unwrap();
        ask();
        let stop = "CREATE TRIGGER stop BEFORE INSERT ON job BEGIN SELECT RAISE(ABORT, 'x'); END";
        s.conn().execute_batch(stop).unwrap();
        assert!(s.finish_job(&job, &json!({})).is_err());
        assert_eq!(s.release_leases().unwrap(), 1);
    }

    /// Acceptance of phase 1: a restart in the middle of a job runs it again, once, and the
    /// old worker cannot overwrite the new run.
    #[test]
    fn restart_hands_back_the_lease_and_fences_the_old_worker() {
        let (_dir, s) = store();
        s.enqueue_job("match", "match:1", &json!({"library_id": 1}), 0)
            .unwrap();
        let old = s.claim_job(10).unwrap().unwrap();
        assert_eq!(s.release_leases().unwrap(), 1);
        let new = s.claim_job(11).unwrap().unwrap();
        assert_eq!(new.id, old.id);
        assert_eq!(new.generation, old.generation + 1);
        assert!(
            !s.finish_job(&old, &json!({})).unwrap(),
            "stale worker fenced"
        );
        assert!(s.claim_job(12).unwrap().is_none(), "not twice");
        assert!(s.finish_job(&new, &json!({"n": 1})).unwrap());
        let outcome = s.last_job_outcome("match:1").unwrap().unwrap();
        assert_eq!(outcome.state, "done");
        assert_eq!(outcome.result, Some(json!({"n": 1})));
    }

    #[test]
    fn failures_back_off_then_die() {
        let (_dir, s) = store();
        s.enqueue_job("match", "match:2", &json!({}), 0).unwrap();
        let mut now = 100;
        for attempt in 1..=MAX_ATTEMPTS {
            let job = s.claim_job(now).unwrap().expect("due");
            assert_eq!(job.attempts, attempt);
            assert!(s.fail_job(&job, "HTTP 429", now).unwrap());
            assert!(
                s.claim_job(now).unwrap().is_none(),
                "not due before the delay"
            );
            now += retry_delay(attempt);
        }
        assert!(s.claim_job(now + 10_000).unwrap().is_none());
        let outcome = s.last_job_outcome("match:2").unwrap().unwrap();
        assert_eq!(
            (outcome.state.as_str(), outcome.error.as_deref()),
            ("dead", Some("HTTP 429"))
        );
        assert!(!s.job_open("match:2").unwrap());
    }

    /// Somebody connects the disk again and asks for a scan: it does not wait for the next try.
    #[test]
    fn asking_for_a_scan_starts_the_one_that_waits() {
        let (_dir, state) = crate::server::testing::state();
        let claim = || {
            state
                .with_store(|s| s.claim_job(auth::now()))
                .unwrap()
                .unwrap()
        };
        let id = enqueue_scan(&state, 1).unwrap();
        let job = claim().unwrap();
        state
            .with_store(|s| s.fail_job(&job, "library folder cannot be read", auth::now()))
            .unwrap()
            .unwrap();
        assert!(claim().is_none());
        assert_eq!(enqueue_scan(&state, 1).unwrap(), id);
        assert_eq!(claim().map(|j| j.id), Some(id));
    }

    #[test]
    fn expired_lease_is_taken_over() {
        let (_dir, s) = store();
        s.enqueue_job("scan", "scan:3", &json!({}), 0).unwrap();
        let first = s.claim_job(0).unwrap().unwrap();
        assert!(s.claim_job(LEASE_SECS - 1).unwrap().is_none());
        let second = s.claim_job(LEASE_SECS + 1).unwrap().unwrap();
        assert_eq!(second.generation, first.generation + 1);
    }
}
