use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub trait Clock {
    fn now(&self) -> Duration;
    /// Sleep for `dur`, returning `false` if interrupted early.
    fn sleep(&mut self, dur: Duration, interrupted: &AtomicBool) -> bool;
    /// Return a jitter factor in `[-1.0, 1.0]`.
    fn jitter_unit(&mut self) -> f64;
}

pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep(&mut self, dur: Duration, interrupted: &AtomicBool) -> bool {
        let target = Instant::now() + dur;
        loop {
            if interrupted.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= target {
                return true;
            }
            let remaining = target - now;
            thread::sleep(remaining.min(Duration::from_millis(50)));
        }
    }

    fn jitter_unit(&mut self) -> f64 {
        let mut buf = [0u8; 8];
        if getrandom::fill(&mut buf).is_err() {
            return 0.0;
        }
        let n = u64::from_le_bytes(buf);
        // Map u64 -> [-1.0, 1.0]
        let frac = (n as f64) / (u64::MAX as f64);
        frac * 2.0 - 1.0
    }
}

/// Deterministic virtual clock for unit tests.
#[derive(Debug, Default)]
pub struct FakeClock {
    pub elapsed: Duration,
    pub sleeps: Vec<Duration>,
    pub jitter: f64,
    pub interrupt_after_sleeps: Option<usize>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.elapsed
    }

    fn sleep(&mut self, dur: Duration, interrupted: &AtomicBool) -> bool {
        if interrupted.load(Ordering::SeqCst) {
            return false;
        }
        self.sleeps.push(dur);
        self.elapsed += dur;
        if let Some(limit) = self.interrupt_after_sleeps {
            if self.sleeps.len() >= limit {
                interrupted.store(true, Ordering::SeqCst);
                return false;
            }
        }
        true
    }

    fn jitter_unit(&mut self) -> f64 {
        self.jitter
    }
}

pub fn apply_jitter(base: Duration, jitter_pct: u8, unit: f64) -> Duration {
    if jitter_pct == 0 {
        return base;
    }
    let factor = 1.0 + (f64::from(jitter_pct) / 100.0) * unit.clamp(-1.0, 1.0);
    let secs = (base.as_secs_f64() * factor).max(0.0);
    Duration::from_secs_f64(secs)
}

pub fn install_ctrlc_flag() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = Arc::clone(&flag);
    let _ = ctrlc::set_handler(move || {
        f.store(true, Ordering::SeqCst);
    });
    flag
}
