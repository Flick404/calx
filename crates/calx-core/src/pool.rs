//! A small pool of worker threads for work that splits into independent pieces.
//!
//! [`for_each`] calls a function once for every item of a list and returns
//! when all the calls have finished. Every thread has its own share of the
//! list, the same share each time, so that a piece of a sheet tends to be
//! worked on by the core that already has it in its cache; a thread that
//! finishes early helps with what is left, so pieces of uneven size still
//! balance out. Where there are no threads to use (in the browser, or when the pool
//! is already busy with someone else's work) the calls simply run one after
//! another on the calling thread, so callers never need a second code path.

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
    imp::for_each(items, f);
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn width() -> usize {
        1
    }

    pub fn for_each<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync) {
        for item in items {
            f(item);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    type Run = dyn Fn(usize) + Sync;

    /// The work on offer: call `run(i)` for every `i` below `total`. A call
    /// for an item somebody else has taken does nothing; `left` counts the
    /// items nobody has taken yet.
    #[derive(Clone, Copy)]
    struct Job {
        run: *const Run,
        left: *const AtomicUsize,
        total: usize,
    }

    /// Thread `who` of `threads` works through a job: its own share of the
    /// items first, then whatever is left.
    ///
    /// # Safety
    /// The job must still be on offer, or the caller must have joined it.
    unsafe fn work(job: Job, who: usize, threads: usize) {
        let run = &*job.run;
        let left = &*job.left;
        let (from, to) = (who * job.total / threads, (who + 1) * job.total / threads);
        for i in from..to {
            run(i);
        }
        if left.load(Ordering::Relaxed) > 0 {
            for i in 0..job.total {
                run(i);
            }
        }
    }

    // SAFETY: the pointers are only followed while the `for_each` call that
    // published the job is still waiting for its workers; see `for_each`.
    unsafe impl Send for Job {}

    struct State {
        job: Option<Job>,
        /// Counts jobs, so that a worker never joins the same job twice.
        epoch: u64,
        /// Workers currently inside a job.
        active: usize,
        panicked: bool,
    }

    struct Shared {
        state: Mutex<State>,
        wake: Condvar,
        done: Condvar,
        /// A copy of `State::epoch` that workers can watch without the lock.
        hint: AtomicU64,
    }

    struct Pool {
        shared: Arc<Shared>,
        workers: usize,
        /// Held by the one caller whose job the workers are doing.
        busy: Mutex<()>,
    }

    /// How long an idle worker keeps looking for the next job before it
    /// goes to sleep. Recalculation hands out several jobs in a row, and a
    /// sleeping thread takes far longer to start than a job takes to run.
    const LINGER: std::time::Duration = std::time::Duration::from_micros(3000);

    fn pool() -> &'static Pool {
        static POOL: OnceLock<Pool> = OnceLock::new();
        POOL.get_or_init(|| {
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(64);
            let shared = Arc::new(Shared {
                state: Mutex::new(State {
                    job: None,
                    epoch: 0,
                    active: 0,
                    panicked: false,
                }),
                wake: Condvar::new(),
                done: Condvar::new(),
                hint: AtomicU64::new(0),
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
            // Watch for a new job for a moment before sleeping.
            let idle = std::time::Instant::now();
            let mut spins = 0u32;
            while shared.hint.load(Ordering::Relaxed) == seen {
                std::hint::spin_loop();
                spins += 1;
                if spins % 256 == 0 && idle.elapsed() > LINGER {
                    break;
                }
            }
            let job = {
                let mut state = shared.state.lock().unwrap();
                loop {
                    match state.job {
                        // SAFETY: the job is still on offer, so its counter is alive.
                        Some(job)
                            if state.epoch != seen
                                && unsafe { (*job.left).load(Ordering::Relaxed) } > 0 =>
                        {
                            seen = state.epoch;
                            state.active += 1;
                            break job;
                        }
                        _ => {
                            // A job that is over, or was never on offer here.
                            seen = state.epoch;
                            state = shared.wake.wait(state).unwrap();
                        }
                    }
                }
            };
            // SAFETY: `active` was raised under the lock while the job was
            // still on offer, and `for_each` waits for it to fall back to
            // zero before the things these pointers refer to go away.
            let outcome = catch_unwind(AssertUnwindSafe(|| unsafe { work(job, who, threads) }));
            let mut state = shared.state.lock().unwrap();
            if outcome.is_err() {
                state.panicked = true;
            }
            state.active -= 1;
            if state.active == 0 {
                shared.done.notify_all();
            }
        }
    }

    /// Takes the job off offer and waits for the workers that joined it.
    struct Finish<'a>(&'a Shared);

    impl Drop for Finish<'_> {
        fn drop(&mut self) {
            let mut state = self.0.state.lock().unwrap();
            state.job = None;
            while state.active > 0 {
                state = self.0.done.wait(state).unwrap();
            }
        }
    }

    pub fn for_each<T: Send>(items: Vec<T>, f: impl Fn(T) + Sync) {
        let pool = pool();
        // One job at a time: a second caller, or a call made from inside a
        // job, does its own work.
        let _busy = match pool.busy.try_lock() {
            Ok(guard) => guard,
            // An earlier job panicked on its way out; the lock itself is fine.
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                for item in items {
                    f(item);
                }
                return;
            }
        };
        let total = items.len();
        let slots: Vec<Mutex<Option<T>>> = items.into_iter().map(|t| Mutex::new(Some(t))).collect();
        let left = AtomicUsize::new(total);
        let run = |i: usize| {
            let item = slots[i].lock().unwrap().take();
            if let Some(item) = item {
                left.fetch_sub(1, Ordering::Relaxed);
                f(item);
            }
        };
        let run_ref: &(dyn Fn(usize) + Sync) = &run;
        // SAFETY: this only erases the lifetime of the borrow. The `Finish`
        // guard below does not let this function return, even by a panic,
        // while any worker can still use the pointer.
        let run_ptr: *const Run =
            unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), *const Run>(run_ref) };
        {
            let mut state = pool.shared.state.lock().unwrap();
            state.job = Some(Job {
                run: run_ptr,
                left: &left,
                total,
            });
            state.epoch += 1;
            state.panicked = false;
            pool.shared.hint.store(state.epoch, Ordering::Relaxed);
        }
        pool.shared.wake.notify_all();
        let finish = Finish(&pool.shared);
        // SAFETY: the job was published just above and `finish` keeps it alive.
        unsafe {
            work(
                Job {
                    run: run_ptr,
                    left: &left,
                    total,
                },
                0,
                pool.workers + 1,
            );
        }
        drop(finish);
        if pool.shared.state.lock().unwrap().panicked {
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
        for round in 0..50 {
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
