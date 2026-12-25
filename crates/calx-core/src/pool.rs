//! A small pool of worker threads for work that splits into independent pieces.
//!
//! [`for_each`] calls a function once for every item of a list and returns
//! when all the calls have finished. Every thread has its own share of the
//! list, the same share each time, so that a piece of a sheet tends to be
//! worked on by the core that already has it in its cache; a thread that
//! finishes early helps with what is left, so pieces of uneven size still
//! balance out. Where there are no threads to use (in the browser, or when
//! the pool is already busy with someone else's work) the calls simply run
//! one after another on the calling thread, so callers never need a second
//! code path.
//!
//! Recalculation hands out many short jobs in a row, each a fraction of a
//! millisecond of work, so what counts here is how little it costs to hand
//! a job out and to know that it is done. Idle workers therefore watch for
//! the next job for a few milliseconds before they go to sleep, and a
//! worker joins and leaves a job without taking a lock.

/// How many threads a call to [`for_each`] can use, the caller included.
pub(crate) fn width() -> usize {
    imp::width()
}

/// Calls `f` once for every item, on several threads when that is possible.
/// Returns when every call has returned. A panic in `f` is passed on.
pub(crate) fn for_each<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync) {
    if items.len() <= 1 || imp::width() <= 1 {
        for item in items {
            f(item);
        }
        return;
    }
    imp::for_each(items, f, || {});
}

/// Like [`for_each`], but the calling thread first does `meanwhile` while
/// the other threads work through the items, and joins them afterwards.
pub(crate) fn for_each_with<T: Send>(
    items: Vec<T>,
    f: impl Fn(T) + Sync,
    meanwhile: impl FnOnce(),
) {
    if items.is_empty() || imp::width() <= 1 {
        meanwhile();
        for item in items {
            f(item);
        }
        return;
    }
    imp::for_each(items, f, meanwhile);
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn width() -> usize {
        1
    }

    pub fn for_each<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync, meanwhile: impl FnOnce()) {
        meanwhile();
        for item in items {
            f(item);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// The work on offer: call `run(i)` for every `i` below `total`. A call
    /// for an item somebody else has taken does nothing; `left` counts the
    /// items nobody has taken yet. It lives on the stack of the thread that
    /// offers it.
    struct Job<'a> {
        run: &'a (dyn Fn(usize) + Sync),
        left: &'a AtomicUsize,
        total: usize,
    }

    impl Job<'_> {
        /// Thread `who` of `threads` works through the job: its own share
        /// of the items first, then whatever is left.
        fn work(&self, who: usize, threads: usize) {
            let (from, to) = (who * self.total / threads, (who + 1) * self.total / threads);
            for i in from..to {
                (self.run)(i);
            }
            if self.left.load(Ordering::Relaxed) > 0 {
                for i in 0..self.total {
                    (self.run)(i);
                }
            }
        }
    }

    struct Shared {
        /// The job on offer, or null.
        job: AtomicPtr<Job<'static>>,
        /// Counts the jobs offered so far.
        epoch: AtomicU64,
        /// Workers that may be looking at `job`.
        active: AtomicUsize,
        /// Workers asleep on `wake`.
        sleepers: AtomicUsize,
        panicked: AtomicBool,
        lock: Mutex<()>,
        wake: Condvar,
    }

    struct Pool {
        shared: Arc<Shared>,
        workers: usize,
        /// Held by the one caller whose job the workers are doing.
        busy: Mutex<()>,
    }

    /// How long an idle worker keeps watching for the next job before it
    /// goes to sleep. Waking a sleeping thread takes longer than most jobs do.
    const LINGER: Duration = Duration::from_millis(3);

    fn pool() -> &'static Pool {
        static POOL: OnceLock<Pool> = OnceLock::new();
        POOL.get_or_init(|| {
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(64);
            let shared = Arc::new(Shared {
                job: AtomicPtr::new(std::ptr::null_mut()),
                epoch: AtomicU64::new(0),
                active: AtomicUsize::new(0),
                sleepers: AtomicUsize::new(0),
                panicked: AtomicBool::new(false),
                lock: Mutex::new(()),
                wake: Condvar::new(),
            });
            let mut workers = 0;
            for i in 1..threads {
                let shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("calx-{i}"))
                    .spawn(move || worker(&shared, i, threads));
                if spawned.is_ok() {
                    workers += 1;
                }
            }
            Pool {
                shared,
                workers,
                busy: Mutex::new(()),
            }
        })
    }

    pub fn width() -> usize {
        pool().workers + 1
    }

    fn worker(shared: &Shared, who: usize, threads: usize) {
        let mut seen = 0u64;
        loop {
            // Watch for the next job for a while, then sleep until one is offered.
            let idle = Instant::now();
            let mut spins = 0u32;
            while shared.epoch.load(Ordering::SeqCst) == seen {
                std::hint::spin_loop();
                spins = spins.wrapping_add(1);
                if spins % 512 == 0 && idle.elapsed() > LINGER {
                    let mut guard = shared.lock.lock().unwrap_or_else(|p| p.into_inner());
                    shared.sleepers.fetch_add(1, Ordering::SeqCst);
                    while shared.epoch.load(Ordering::SeqCst) == seen {
                        guard = shared.wake.wait(guard).unwrap_or_else(|p| p.into_inner());
                    }
                    shared.sleepers.fetch_sub(1, Ordering::SeqCst);
                    break;
                }
            }
            seen = shared.epoch.load(Ordering::SeqCst);
            // Say "I may be looking at the job" before looking: the thread
            // that offers a job takes it back first and then waits for
            // `active` to fall to zero, so either it sees this worker and
            // waits for it, or this worker finds the job gone.
            shared.active.fetch_add(1, Ordering::SeqCst);
            let job = shared.job.load(Ordering::SeqCst);
            if !job.is_null() {
                // SAFETY: see above; the job outlives every worker counted in `active`.
                let job = unsafe { &*job };
                if job.left.load(Ordering::Relaxed) > 0
                    && catch_unwind(AssertUnwindSafe(|| job.work(who, threads))).is_err()
                {
                    shared.panicked.store(true, Ordering::SeqCst);
                }
            }
            shared.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Takes the job back and waits for the workers that may be using it.
    struct Finish<'a>(&'a Shared);

    impl Drop for Finish<'_> {
        fn drop(&mut self) {
            self.0.job.store(std::ptr::null_mut(), Ordering::SeqCst);
            let mut spins = 0u32;
            while self.0.active.load(Ordering::SeqCst) != 0 {
                std::hint::spin_loop();
                spins = spins.wrapping_add(1);
                if spins % 4096 == 0 {
                    // A worker was put off the processor in the middle of a piece.
                    std::thread::yield_now();
                }
            }
        }
    }

    pub fn for_each<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync, meanwhile: impl FnOnce()) {
        let pool = pool();
        // One job at a time: a second caller, or a call made from inside a
        // job, does its own work.
        let _busy = match pool.busy.try_lock() {
            Ok(guard) => guard,
            // An earlier job panicked on its way out; the lock itself is fine.
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                meanwhile();
                for item in items {
                    f(item);
                }
                return;
            }
        };
        let shared = &*pool.shared;
        let total = items.len();
        let slots: Vec<Mutex<Option<T>>> = items.into_iter().map(|t| Mutex::new(Some(t))).collect();
        let left = AtomicUsize::new(total);
        let run = |i: usize| {
            let item = slots[i].lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(item) = item {
                left.fetch_sub(1, Ordering::Relaxed);
                f(item);
            }
        };
        let job = Job {
            run: &run,
            left: &left,
            total,
        };
        shared.panicked.store(false, Ordering::SeqCst);
        // SAFETY: only the lifetime is erased. `Finish` takes the pointer
        // back and waits for every worker that may have read it before this
        // function returns, even by a panic.
        let erased = &job as *const Job<'_> as *mut Job<'static>;
        shared.job.store(erased, Ordering::SeqCst);
        shared.epoch.fetch_add(1, Ordering::SeqCst);
        if shared.sleepers.load(Ordering::SeqCst) > 0 {
            let _guard = shared.lock.lock().unwrap_or_else(|p| p.into_inner());
            shared.wake.notify_all();
        }
        let finish = Finish(shared);
        meanwhile();
        job.work(0, pool.workers + 1);
        drop(finish);
        if shared.panicked.load(Ordering::SeqCst) {
            panic!("a calculation thread panicked");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_item_is_handled_once() {
        for round in 0..200 {
            let n = 1 + round * 7;
            let hits: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
            for_each((0..n).collect(), |i: usize| {
                hits[i].fetch_add(1, Ordering::Relaxed);
            });
            assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1));
        }
    }

    #[test]
    fn items_can_be_mutable_pieces_of_one_buffer() {
        let mut data = vec![0u64; 10_000];
        let pieces: Vec<(usize, &mut [u64])> = data.chunks_mut(333).enumerate().collect();
        for_each(pieces, |(k, piece)| {
            for (i, x) in piece.iter_mut().enumerate() {
                *x = (k * 333 + i) as u64;
            }
        });
        assert!(data.iter().enumerate().all(|(i, x)| *x == i as u64));
    }

    #[test]
    fn a_call_from_inside_a_job_still_finishes() {
        let total = AtomicUsize::new(0);
        for_each((0..8).collect(), |_: usize| {
            for_each((0..8).collect(), |_: usize| {
                total.fetch_add(1, Ordering::Relaxed);
            });
        });
        assert_eq!(total.load(Ordering::Relaxed), 64);
    }

    #[test]
    fn the_caller_can_do_something_else_meanwhile() {
        let count = AtomicUsize::new(0);
        let mut done_meanwhile = false;
        for_each_with(
            (0..300).collect(),
            |_: usize| {
                count.fetch_add(1, Ordering::Relaxed);
            },
            || done_meanwhile = true,
        );
        assert!(done_meanwhile);
        assert_eq!(count.load(Ordering::Relaxed), 300);
    }

    #[test]
    fn jobs_after_a_pause_still_run() {
        // Long enough for the workers to have gone to sleep in between.
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let count = AtomicUsize::new(0);
            for_each((0..500).collect(), |_: usize| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            assert_eq!(count.load(Ordering::Relaxed), 500);
        }
    }

    #[test]
    fn a_panic_is_passed_on() {
        let caught = std::panic::catch_unwind(|| {
            for_each((0..64).collect(), |i: usize| {
                if i == 40 {
                    panic!("boom");
                }
            });
        });
        assert!(caught.is_err());
        // The pool still works afterwards.
        let count = AtomicUsize::new(0);
        for_each((0..64).collect(), |_: usize| {
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(count.load(Ordering::Relaxed), 64);
    }
}
