//! Background sampling: one long-lived thread per [`Monitor`] that owns the
//! [`Sampler`] (so stop/start never re-scans the machine) and sleeps on a
//! condition variable, waking only to sample or when told to change.
//!
//! `start` / `stop` only flip state under a short lock and notify; nothing
//! ever joins the thread while holding a lock, so they return immediately
//! whatever the thread is doing (creating the sampler, mid-sample…).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::{History, Needs, Sample, Sampler};

pub struct Monitor {
    inner: Arc<Inner>,
    spawned: bool,
}

struct Inner {
    st: Mutex<State>,
    cv: Condvar,
    /// `seq` of the newest sample in `history` (0 = none): cheap to poll.
    seq: AtomicU64,
}

struct State {
    history: History,
    running: bool,
    shutdown: bool,
    interval: Duration,
    needs: Needs,
    /// Bumped by every stopped → running transition; samples taken for an
    /// older run are dropped.
    run: u64,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock must not disable sampling for good.
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Monitor {
    pub fn new(cap: usize) -> Monitor {
        Monitor {
            inner: Arc::new(Inner {
                st: Mutex::new(State {
                    history: History::new(cap),
                    running: false,
                    shutdown: false,
                    interval: Duration::from_secs(1),
                    needs: Needs::default(),
                    run: 0,
                }),
                cv: Condvar::new(),
                seq: AtomicU64::new(0),
            }),
            spawned: false,
        }
    }

    /// What to read on the next samples (takes effect without a restart).
    pub fn set_needs(&self, needs: Needs) {
        let mut g = self.inner.lock();
        g.needs = needs;
    }

    /// Start sampling every `interval`, or just retime if already running.
    /// A restart after `stop` begins with an empty history.
    pub fn start(&mut self, interval: Duration) {
        {
            let mut g = self.inner.lock();
            g.interval = interval;
            if !g.running {
                g.running = true;
                g.run += 1;
                g.history.clear();
                self.inner.seq.store(0, Ordering::Release);
            }
        }
        self.inner.cv.notify_all();
        if !self.spawned {
            let inner = self.inner.clone();
            self.spawned = std::thread::Builder::new()
                .name("tourbillon-perf".into())
                .spawn(move || run(inner))
                .is_ok();
        }
    }

    /// Stop sampling (returns at once; the history is kept until a restart).
    pub fn stop(&mut self) {
        self.inner.lock().running = false;
        self.inner.cv.notify_all();
    }

    pub fn running(&self) -> bool {
        self.inner.lock().running
    }

    /// `seq` of the newest sample, 0 before the first of this run.
    pub fn seq(&self) -> u64 {
        self.inner.seq.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Sample> {
        self.inner.lock().history.latest().cloned()
    }

    pub fn history(&self) -> Vec<Sample> {
        self.inner.lock().history.iter().cloned().collect()
    }
}

impl Drop for Monitor {
    /// Tell the thread to exit; it is not joined (it may be mid-sample).
    fn drop(&mut self) {
        let mut g = self.inner.lock();
        g.shutdown = true;
        g.running = false;
        drop(g);
        self.inner.cv.notify_all();
    }
}

fn run(inner: Arc<Inner>) {
    let mut sampler: Option<Sampler> = None;
    let mut primed_run = 0;
    let mut last = Instant::now();
    loop {
        // Sleep until running.
        let mut g = inner.lock();
        while !g.running && !g.shutdown {
            g = inner.cv.wait(g).unwrap_or_else(|p| p.into_inner());
        }
        if g.shutdown {
            return;
        }
        let run_id = g.run;
        drop(g);

        let s = sampler.get_or_insert_with(Sampler::new);
        if primed_run != run_id {
            s.prime();
            primed_run = run_id;
            last = Instant::now();
        }

        // Wait one interval; wake early on stop / restart / shutdown, and
        // follow interval changes.
        let mut g = inner.lock();
        loop {
            if !g.running || g.shutdown || g.run != run_id {
                break;
            }
            let due = last + g.interval;
            let now = Instant::now();
            if now >= due {
                break;
            }
            g = inner
                .cv
                .wait_timeout(g, due - now)
                .map(|r| r.0)
                .unwrap_or_else(|p| p.into_inner().0);
        }
        if !g.running || g.shutdown || g.run != run_id {
            continue;
        }
        s.needs = g.needs;
        drop(g);

        let sample = s.sample();
        last = Instant::now();
        let mut g = inner.lock();
        if g.running && g.run == run_id {
            let seq = sample.seq;
            g.history.push(sample);
            inner.seq.store(seq, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: stop() then start() used to join a thread that never saw
    /// the stop, blocking for seconds.
    #[test]
    fn fast_start_stop_start_never_blocks() {
        let mut m = Monitor::new(10);
        let t0 = Instant::now();
        for _ in 0..200 {
            m.start(Duration::from_millis(250));
            std::thread::sleep(Duration::from_millis(1));
            m.stop();
            m.start(Duration::from_millis(250));
            m.stop();
        }
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        // Still samples afterwards.
        m.start(Duration::from_millis(250));
        let t1 = Instant::now();
        while m.seq() == 0 && t1.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(m.seq() > 0, "no sample after restart");
        assert!(m.latest().is_some());
        // Pause / resume (what `p p` in watch does) stays instant too.
        let t2 = Instant::now();
        for _ in 0..50 {
            m.stop();
            m.start(Duration::from_millis(250));
        }
        assert!(t2.elapsed() < Duration::from_millis(500));
        // A restart starts a fresh history.
        assert!(m.history().len() <= 1);
    }
}
