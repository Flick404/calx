//! Timings of the parts of a recalculation.
//!
//! Off unless [`enable`] turns it on, and then every part of a
//! recalculation that is worth knowing about adds a line to a log that
//! [`take`] hands over. `calx-cli bench --trace` prints it. In the browser
//! there is no clock to read, and nothing is recorded.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static ON: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());

/// Turns the recording of timings on or off.
pub fn enable(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The timings recorded since the last call, in milliseconds, in the order they ended.
pub fn take() -> Vec<(String, f64)> {
    std::mem::take(&mut *LOG.lock().unwrap_or_else(|p| p.into_inner()))
}

/// Times whatever happens until it is dropped.
pub(crate) struct Span {
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<(String, std::time::Instant)>,
}

/// Starts timing a part of the work. The label is only built when timings are on.
pub(crate) fn span(label: impl FnOnce() -> String) -> Span {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Span {
            running: ON
                .load(Ordering::Relaxed)
                .then(|| (label(), std::time::Instant::now())),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = label;
        let _ = &ON;
        Span {}
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((label, start)) = self.running.take() {
            let ms = start.elapsed().as_secs_f64() * 1e3;
            LOG.lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((label, ms));
        }
    }
}
