//! An in-memory queue driver for the retry tests (worker and mail), registered with `Drivers::extend`
//! (`laravel-rust-queue-0.4.0/src/queue/driver.rs:497`). Each reservation counts as an attempt,
//! as the built-in drivers count it (`driver.rs:197-201`). A released job is available again at
//! once: the delay is recorded, not waited out. A job that ends keeps its record.

use std::sync::Mutex;
use std::time::Duration;

use laravel::queue::{Driver, Failed, Reservation, ReservedJob};

pub(crate) static QUEUE: Mutex<Vec<Stored>> = Mutex::new(Vec::new());

pub(crate) struct Stored {
    payload: String,
    attempts: u32,
    reserved: bool,
    released_for: Vec<Duration>,
    ended: Option<String>,
}

/// One job, its attempts, its release delays and how it ended (`None` while it is queued).
pub(crate) fn only_job() -> (u32, Vec<Duration>, Option<String>) {
    let queue = QUEUE.lock().unwrap();
    assert_eq!(queue.len(), 1, "one job dispatched");
    let job = &queue[0];
    (job.attempts, job.released_for.clone(), job.ended.clone())
}

pub(crate) struct Memory;

impl Driver for Memory {
    type Job = MemoryJob;

    async fn push(&self, _queue: &str, payload: String, _delay: Duration) -> laravel::Result<()> {
        QUEUE.lock().unwrap().push(Stored {
            payload,
            attempts: 0,
            reserved: false,
            released_for: Vec::new(),
            ended: None,
        });
        Ok(())
    }

    async fn reserve(&self, _queues: &[String]) -> laravel::Result<Option<MemoryJob>> {
        let mut queue = QUEUE.lock().unwrap();
        let next = queue
            .iter_mut()
            .enumerate()
            .find(|(_, job)| !job.reserved && job.ended.is_none());
        Ok(next.map(|(index, job)| {
            job.reserved = true;
            job.attempts += 1;
            MemoryJob {
                index,
                payload: job.payload.clone(),
                attempts: job.attempts,
            }
        }))
    }

    async fn clear(&self, _queue: &str) -> laravel::Result<u64> {
        Ok(0)
    }
}

pub(crate) struct MemoryJob {
    index: usize,
    payload: String,
    attempts: u32,
}

impl MemoryJob {
    fn end(&self, how: String) {
        QUEUE.lock().unwrap()[self.index].ended = Some(how);
    }
}

impl ReservedJob for MemoryJob {
    fn queue(&self) -> &str {
        "default"
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> laravel::Result<Reservation> {
        Ok(Reservation::Held)
    }

    async fn delete(&self) -> laravel::Result<Reservation> {
        self.end("deleted".to_owned());
        Ok(Reservation::Held)
    }

    async fn release(&self, delay: Duration) -> laravel::Result<Reservation> {
        let mut queue = QUEUE.lock().unwrap();
        let job = &mut queue[self.index];
        job.reserved = false;
        job.released_for.push(delay);
        Ok(Reservation::Held)
    }

    async fn fail(&self, error: &laravel::Error) -> laravel::Result<Failed> {
        self.end(format!("failed: {error}"));
        Ok(Failed::Removed)
    }
}
