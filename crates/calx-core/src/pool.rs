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
    imp::for_each(0, items, f, || {});
}

/// Like [`for_each`], but the calling thread first does `meanwhile` while
/// the other threads work through the items, and joins them afterwards.
/// The first `urgent` items are started before any other, one by each of
/// the first threads to arrive: for the few large items of a job that
/// would otherwise wait behind a thread's share of small ones.
pub(crate) fn for_each_with<T: Send>(
    urgent: usize,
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
    imp::for_each(urgent.min(items.len()), items, f, meanwhile);
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn width() -> usize {
        1
    }

    pub fn for_each<T: Send>(
        _urgent: usize,
        items: Vec<T>,
        f: impl Fn(T) + Sync,
        meanwhile: impl FnOnce(),
    ) {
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
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// The work on offer: items `0..total`. `claim(i)` says whether the
    /// calling thread is the one to do item `i` (somebody else may have
    /// taken it), `exec(i)` does it. The first `urgent` items are not to
    /// wait behind the others. It lives on the stack of the thread that
    /// offers it.
    struct Job<'a> {
        claim: &'a (dyn Fn(usize) -> bool + Sync),
        exec: &'a (dyn Fn(usize) + Sync),
        total: usize,
        urgent: usize,
    }

    impl Job<'_> {
        /// Thread `who` of `threads` works through the job: one of the
        /// urgent items if it gets one, then its own share of the others,
        /// then whatever nobody has taken, starting behind its own share
        /// so that the threads do not all go for the same items. Nothing
        /// here is written by every thread for every item: a count of
        /// what is left, kept that way, cost more than the items did.
        ///
        /// `found_work` is called once, when the thread gets its first
        /// item: that is when it is worth waking more sleepers. A small
        /// job is over before the first of them is up, and the rest are
        /// then left asleep.
        fn work(&self, who: usize, threads: usize, found_work: &dyn Fn()) {
            let mut first = true;
            let mut take = |i: usize| {
                if !(self.claim)(i) {
                    return false;
                }
                if std::mem::take(&mut first) {
                    found_work();
                }
                (self.exec)(i);
                true
            };
            for i in 0..self.urgent {
                if take(i) {
                    break;
                }
            }
            let rest = self.total - self.urgent;
            let from = self.urgent + who * rest / threads;
            let to = self.urgent + (who + 1) * rest / threads;
            for i in from..to {
                take(i);
            }
            for step in 0..self.total {
                take((to + step) % self.total);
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
        panicked: AtomicBool,
        /// For each worker, by its number: whether it has gone to sleep and
        /// has to be woken for the next job.
        asleep: Vec<AtomicBool>,
        /// The workers' threads, by number, to wake them by.
        threads: OnceLock<Vec<Option<std::thread::Thread>>>,
    }

    /// Each thread that learns of a job wakes this many sleepers, who wake
    /// as many each: the caller is back at work after a few wake-ups, and
    /// no worker is more than two steps from it on any machine this size.
    const FAN: usize = 4;

    impl Shared {
        /// Thread `who` (0 is the caller) wakes the sleeping workers that
        /// are its to wake.
        fn pass_on(&self, who: usize) {
            let Some(threads) = self.threads.get() else {
                return;
            };
            for worker in who * FAN + 1..=who * FAN + FAN {
                let asleep = self
                    .asleep
                    .get(worker)
                    .is_some_and(|a| a.load(Ordering::SeqCst));
                if asleep {
                    if let Some(Some(thread)) = threads.get(worker) {
                        thread.unpark();
                    }
                }
            }
        }
    }

    struct Pool {
        shared: Arc<Shared>,
        workers: usize,
        /// Held by the one caller whose job the workers are doing.
        busy: Mutex<()>,
    }

    /// How long an idle worker keeps watching for the next job before it
    /// goes to sleep. Watching keeps a processor busy, which slows down
    /// whatever the calling thread does on its own in the meantime (the
    /// two share a core, as often as not); sleeping costs the next job a
    /// few hundredths of a millisecond until everybody is back. So: long
    /// enough to bridge the jobs of one recalculation, no longer. (Timed on
    /// a 24-core laptop at 0.06, 0.15, 0.4, 1 and 3 ms: this was the best
    /// across full recalculations and single edits.)
    const LINGER: Duration = Duration::from_micros(400);

    fn pool() -> &'static Pool {
        static POOL: OnceLock<Pool> = OnceLock::new();
        POOL.get_or_init(|| {
            // CALX_THREADS limits the number of threads used (1 = no extra threads).
            let asked = std::env::var("CALX_THREADS")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|n| *n >= 1);
            let threads = asked
                .unwrap_or_else(|| {
                    let logical = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(1);
                    // On x86 the logical processors mostly come two to a
                    // core, and the second thread on a core adds little
                    // here while it slows the first, the calling thread
                    // included. With every one of them busy, any thread
                    // the system takes off its processor also holds up
                    // the rest. Three quarters of them was both quicker
                    // and steadier than all (timed on a laptop with 8
                    // cores of two threads and 16 of one). Elsewhere a
                    // logical processor is a core.
                    if cfg!(any(target_arch = "x86", target_arch = "x86_64")) && logical >= 8 {
                        logical * 3 / 4
                    } else {
                        logical
                    }
                })
                .min(64);
            let shared = Arc::new(Shared {
                job: AtomicPtr::new(std::ptr::null_mut()),
                epoch: AtomicU64::new(0),
                active: AtomicUsize::new(0),
                panicked: AtomicBool::new(false),
                asleep: (0..threads).map(|_| AtomicBool::new(false)).collect(),
                threads: OnceLock::new(),
            });
            let mut workers = 0;
            let mut handles: Vec<Option<std::thread::Thread>> = vec![None];
            for i in 1..threads {
                let shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("calx-{i}"))
                    .spawn(move || worker(&shared, i, threads));
                handles.push(spawned.ok().map(|handle| {
                    workers += 1;
                    handle.thread().clone()
                }));
            }
            let _ = shared.threads.set(handles);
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
                if spins % 64 == 0 && idle.elapsed() > LINGER && shared.threads.get().is_some() {
                    // Say so first, then look once more: whoever offers a
                    // job after this look finds the note and wakes this
                    // thread, and a wake-up that comes before the sleep
                    // makes the sleep return at once.
                    shared.asleep[who].store(true, Ordering::SeqCst);
                    while shared.epoch.load(Ordering::SeqCst) == seen {
                        std::thread::park();
                    }
                    shared.asleep[who].store(false, Ordering::SeqCst);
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
                let call_for_help = || shared.pass_on(who);
                if catch_unwind(AssertUnwindSafe(|| job.work(who, threads, &call_for_help)))
                    .is_err()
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

    pub fn for_each<T: Send>(
        urgent: usize,
        items: Vec<T>,
        f: impl Fn(T) + Sync,
        meanwhile: impl FnOnce(),
    ) {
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
        // Whether an item has been taken. Looking at a flag that is already
        // set costs next to nothing, which matters when every thread looks
        // for leftovers at the end.
        let taken: Vec<AtomicBool> = (0..total).map(|_| AtomicBool::new(false)).collect();
        let claim =
            |i: usize| !(taken[i].load(Ordering::Relaxed) || taken[i].swap(true, Ordering::AcqRel));
        let exec = |i: usize| {
            let item = slots[i].lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(item) = item {
                f(item);
            }
        };
        let job = Job {
            claim: &claim,
            exec: &exec,
            total,
            urgent,
        };
        shared.panicked.store(false, Ordering::SeqCst);
        // SAFETY: only the lifetime is erased. `Finish` takes the pointer
        // back and waits for every worker that may have read it before this
        // function returns, even by a panic.
        let erased = &job as *const Job<'_> as *mut Job<'static>;
        shared.job.store(erased, Ordering::SeqCst);
        shared.epoch.fetch_add(1, Ordering::SeqCst);
        shared.pass_on(0);
        let finish = Finish(shared);
        meanwhile();
        job.work(0, pool.workers + 1, &|| {});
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
            0,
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
    fn urgent_items_are_handled_once_like_the_others() {
        for urgent in [0, 1, 3, 40, 500] {
            for n in [1usize, 2, 5, 97, 400] {
                let hits: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
                for_each_with(
                    urgent,
                    (0..n).collect(),
                    |i: usize| {
                        hits[i].fetch_add(1, Ordering::Relaxed);
                    },
                    || {},
                );
                assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1));
            }
        }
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
