//! Optional diagnostics. No samples leave the callback. Only the control
//! thread creates/destroys entries or serializes a sparse histogram snapshot.
use super::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock, Weak};
use std::time::Instant;

static ROUTES: Mutex<Vec<Weak<Profile>>> = Mutex::new(Vec::new());
pub(super) static EXPIRIES: AtomicUsize = AtomicUsize::new(0);
pub(super) static REVOKED: AtomicUsize = AtomicUsize::new(0);
pub(super) static OWNER_UNKNOWN: AtomicUsize = AtomicUsize::new(0);
pub(super) static OWNER_OTHER: AtomicUsize = AtomicUsize::new(0);
pub(super) static PARAM_MISSING: AtomicUsize = AtomicUsize::new(0);
pub(super) static STALLED: AtomicUsize = AtomicUsize::new(0);
static START: OnceLock<Instant> = OnceLock::new();
pub(super) fn now() -> usize {
    START.get().map_or(0, |s| s.elapsed().as_nanos() as usize)
}
pub(super) fn nanos(ts: cpal::StreamInstant) -> usize {
    ts.duration_since(cpal::StreamInstant::ZERO).as_nanos() as usize
}
struct Hist<const N: usize>([AtomicUsize; N]);
impl<const N: usize> Default for Hist<N> {
    fn default() -> Self {
        Self([const { AtomicUsize::new(0) }; N])
    }
}
impl<const N: usize> Hist<N> {
    fn add(&self, x: usize) {
        self.0[x.min(N - 1)].fetch_add(1, Relaxed);
    }
    fn read(&self) -> Vec<(usize, usize)> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let n = n.load(Relaxed);
                (n != 0).then_some((i, n))
            })
            .collect()
    }
}
#[derive(Default)]
struct Side {
    time: AtomicUsize,
    device: AtomicUsize,
    period: Hist<513>,
    gap: Hist<201>,
    cost: Hist<401>,
    late: AtomicUsize,
    frames: AtomicUsize,
    paused: AtomicUsize,
}
impl Side {
    fn begin(&self, t: usize, device: usize, n: usize) {
        let prev = self.time.swap(t, Relaxed);
        let dt = t.saturating_sub(prev);
        if prev != 0 {
            self.gap.add(dt / 10000);
            if dt > 20_000_000 {
                self.paused.fetch_add(1, Relaxed);
            }
        }
        self.device.store(device, Relaxed);
        self.period.add(n);
        self.frames.fetch_add(n, Relaxed);
    }
    fn end(&self, t: usize, n: usize) {
        let cost = t.saturating_sub(self.time.load(Relaxed));
        self.cost.add(cost.div_ceil(1000));
        if cost > n * 1_000_000_000 / 48000 {
            self.late.fetch_add(1, Relaxed);
        }
    }
    fn snapshot(&self) -> Value {
        json!({"mono_ns":self.time.load(Relaxed),"device_ns":self.device.load(Relaxed),
          "period":self.period.read(),"gap_10us":self.gap.read(),"cost_us":self.cost.read(),
          "late":self.late.load(Relaxed),"frames":self.frames.load(Relaxed),"pauses":self.paused.load(Relaxed)})
    }
}
#[derive(Default)]
pub(super) struct Profile {
    period: RouteClock,
    id: usize,
    from: String,
    to: String,
    inline: bool,
    input: Side,
    output: Side,
    stamps: Vec<AtomicUsize>,
    delay: Hist<2001>,
    nonzero_delay: Hist<2001>,
    signal: AtomicUsize,
    missing_stamp: AtomicUsize,
    next_input: AtomicUsize,
    next_output: AtomicUsize,
    fill: Hist<121>,
    idle: Hist<121>,
    pub(super) standby: AtomicBool,
    pub(super) switches: AtomicUsize,
    pub(super) drop_active: AtomicUsize,
    pub(super) drop_idle: AtomicUsize,
    pub(super) quiet: AtomicUsize,
    pub(super) excess: AtomicUsize,
    pub(super) starved: AtomicUsize,
    last_quiet: AtomicUsize,
    after_quiet: Hist<101>,
    last_short: AtomicUsize,
    short_gap: Hist<201>,
    short_age: Hist<201>,
    last_short_input: AtomicUsize,
    last_quiet_t: AtomicUsize,
    pub(super) standby_skipped: AtomicUsize,
    pub(super) takeover_skipped: AtomicUsize,
    pub(super) expired_idle: AtomicUsize,
    pub(super) recovered: AtomicUsize,
    pub(super) recovered_active: AtomicUsize,
    pub(super) discarded: AtomicUsize,
}
impl std::ops::Deref for Profile {
    type Target = RouteClock;
    fn deref(&self) -> &RouteClock {
        &self.period
    }
}
pub(super) fn register(
    id: usize,
    from: &str,
    to: &str,
    inline: bool,
    capacity: usize,
) -> Arc<Profile> {
    START.get_or_init(Instant::now);
    #[cfg(target_os = "macos")]
    #[allow(deprecated)]
    TIMEBASE.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: CoreAudio uses Mach host time, with a process-wide conversion ratio.
        unsafe { libc::mach_timebase_info(&mut info) };
        (info.numer as u64, info.denom.max(1) as u64)
    });
    let p = Arc::new(Profile {
        id,
        from: from.to_owned(),
        to: to.to_owned(),
        inline,
        stamps: (0..capacity.min(8192))
            .map(|_| AtomicUsize::new(0))
            .collect(),
        ..Default::default()
    });
    let mut routes = ROUTES.lock().unwrap();
    routes.retain(|r| r.strong_count() != 0);
    routes.push(Arc::downgrade(&p));
    p
}
impl Profile {
    pub(super) fn stamp(&self, producer: &HeapProd<f32>, samples: usize, channels: usize) {
        let capacity = producer.capacity().get();
        let index = producer.write_index();
        let available = producer.vacant_len().min(samples);
        let start = self.next_input.fetch_add(samples / channels, Relaxed);
        let t = self.input.device.load(Relaxed);
        if capacity > self.stamps.len() || t == 0 {
            return;
        }
        for i in (0..available).step_by(channels) {
            self.stamps[(index + i) % capacity]
                .store(t + (start + i / channels) * 1_000_000_000 / 48000, Relaxed);
        }
    }
    pub(super) fn output(&self, queued: usize) {
        self.fill.add(queued);
    }
    pub(super) fn read(
        &self,
        consumer: &HeapCons<f32>,
        channels: usize,
        samples: (&[f32], &[f32]),
        n: usize,
    ) {
        let played = self.next_output.fetch_add(n, Relaxed);
        let available = samples.0.len() + samples.1.len();
        if available == 0 {
            return;
        }
        let signal = samples
            .0
            .iter()
            .chain(samples.1.iter())
            .take(n * channels)
            .any(|x| *x != 0.);
        if signal {
            self.signal.fetch_add(1, Relaxed);
        }
        let index = consumer.read_index() % consumer.capacity().get();
        if let Some(slot) = self.stamps.get(index) {
            let src = slot.load(Relaxed);
            let dst = self.output.device.load(Relaxed) + played * 1_000_000_000 / 48000;
            if src > 0 && dst >= src {
                self.delay.add((dst - src) / 10000);
                if signal {
                    self.nonzero_delay.add((dst - src) / 10000);
                }
                return;
            }
        }
        self.missing_stamp.fetch_add(1, Relaxed);
    }
    pub(super) fn idle(&self, queued: usize) {
        self.idle.add(queued);
    }
    pub(super) fn dropped(&self, n: usize) {
        (if self.standby.load(Relaxed) {
            &self.drop_idle
        } else {
            &self.drop_active
        })
        .fetch_add(n, Relaxed);
    }
    pub(super) fn quiet(&self, n: usize) {
        self.quiet.fetch_add(n, Relaxed);
        self.last_quiet
            .store(self.output.frames.load(Relaxed), Relaxed);
        self.last_quiet_t.store(now(), Relaxed);
    }
    pub(super) fn short(&self, n: usize) {
        self.starved.fetch_add(n, Relaxed);
        let t = now();
        let input = self.input.time.load(Relaxed);
        self.last_short_input.store(input, Relaxed);
        self.last_short.store(t, Relaxed);
        self.short_age.add(t.saturating_sub(input) / 10000);
        self.short_gap
            .add(t.saturating_sub(self.output.time.load(Relaxed)) / 10000);
        let quiet = self.last_quiet.load(Relaxed);
        if quiet != 0 {
            self.after_quiet
                .add(self.output.frames.load(Relaxed).saturating_sub(quiet) / 480);
        }
    }
    fn snapshot(&self) -> Value {
        json!({"id":self.id,"from":self.from,"to":self.to,"inline":self.inline,"standby":self.standby.load(Relaxed),
            "input":self.input.snapshot(),"output":self.output.snapshot(),"queue":self.fill.read(),"idle":self.idle.read(),
            "latency_10us":self.delay.read(),"active_10us":self.nonzero_delay.read(),"nonzero_blocks":self.signal.load(Relaxed),"unstamped":self.missing_stamp.load(Relaxed),"quiet":self.quiet.load(Relaxed),"excess":self.excess.load(Relaxed),
            "starved":self.starved.load(Relaxed),"drop_active":self.drop_active.load(Relaxed),"drop_idle":self.drop_idle.load(Relaxed),
            "switches":self.switches.load(Relaxed),"short_after_quiet_10ms":self.after_quiet.read(),"short_age_10us":self.short_age.read(),
            "last_quiet_ns":self.last_quiet_t.load(Relaxed),"last_short_ns":self.last_short.load(Relaxed),
            "short_offset_10us":self.short_gap.read(),"last_short_input_ns":self.last_short_input.load(Relaxed),
            "recovered_active":self.recovered_active.load(Relaxed),"recovered":self.recovered.load(Relaxed),"standby_skipped":self.standby_skipped.load(Relaxed),"takeover_skipped":self.takeover_skipped.load(Relaxed),"expired_idle":self.expired_idle.load(Relaxed),"discarded":self.discarded.load(Relaxed)})
    }
}
// Only the control loop runs these timers. The bins saturate at one
// second. Keep the exact maximum and timestamp for longer HAL stalls.
#[derive(Default)]
struct Timing {
    ms: Hist<1001>,
    worst_us: AtomicUsize,
    worst_at: AtomicUsize,
    last_end: AtomicUsize,
    gap_ms: Hist<1001>,
}
const STAGES: [&str; 7] = [
    "owner_params",
    "inventory",
    "headphones",
    "services",
    "monitors",
    "sync",
    "tick",
];
static CONTROL: OnceLock<[Timing; STAGES.len()]> = OnceLock::new();
pub(crate) struct Timer(&'static Timing, Instant);
pub(crate) fn timer(name: &str) -> Timer {
    let index = STAGES.iter().position(|&n| n == name).unwrap();
    Timer(
        &CONTROL.get_or_init(Default::default)[index],
        Instant::now(),
    )
}
impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed().as_micros() as usize;
        let at = now();
        self.0.ms.add(elapsed / 1000);
        if elapsed > self.0.worst_us.fetch_max(elapsed, Relaxed) {
            self.0.worst_at.store(at, Relaxed);
        }
        let last = self.0.last_end.swap(at, Relaxed);
        if last != 0 {
            self.0.gap_ms.add(at.saturating_sub(last) / 1_000_000);
        }
    }
}
fn control_snapshot() -> Value {
    let mut v = json!({});
    if let Some(control) = CONTROL.get() {
        for (name, t) in STAGES.iter().zip(control) {
            v[*name] = json!({"ms":t.ms.read(),"worst_us":t.worst_us.load(Relaxed),"worst_at":t.worst_at.load(Relaxed),"gap_ms":t.gap_ms.read()});
        }
    }
    v
}
pub(crate) fn snapshot() -> Value {
    let routes = ROUTES.lock().unwrap();
    json!({"mono_ns":now(),"control":control_snapshot(),"expired":EXPIRIES.load(Relaxed),"revoked":REVOKED.load(Relaxed),"unknown":OWNER_UNKNOWN.load(Relaxed),"other":OWNER_OTHER.load(Relaxed),"missing":PARAM_MISSING.load(Relaxed),"stalled":STALLED.load(Relaxed),"routes":routes.iter().filter_map(Weak::upgrade).map(|p|p.snapshot()).collect::<Vec<_>>()})
}
impl InputState {
    pub(super) fn profiled(&mut self, n: usize, device: usize, run: impl FnOnce(&mut Self)) {
        let t = now();
        let all = |s: &Self, start: bool, t: usize| {
            let visit = |p: &RouteProducer| {
                if start {
                    p.input_frames.next_input.store(0, Relaxed);
                    p.input_frames.input.begin(t, device, n)
                } else {
                    p.input_frames.input.end(t, n)
                }
            };
            s.producers.iter().for_each(visit);
            #[cfg(target_os = "macos")]
            for tap in &s.taps {
                tap.outputs.iter().for_each(visit);
            }
        };
        all(self, true, t);
        run(self);
        all(self, false, now());
    }
}
impl OutputState {
    pub(super) fn profiled(&mut self, n: usize, device: usize, run: impl FnOnce(&mut Self)) {
        let all = |s: &Self, start: bool, t: usize| {
            let visit = |p: &ConsumerEntry| {
                if start {
                    p.input_frames.next_output.store(0, Relaxed);
                    p.input_frames.output.begin(t, device, n)
                } else {
                    p.input_frames.output.end(t, n)
                }
            };
            s.consumers.iter().for_each(visit);
            #[cfg(target_os = "macos")]
            for alt in &s.alternates {
                visit(&alt.other);
            }
        };
        all(self, true, now());
        run(self);
        all(self, false, now());
    }
}
#[cfg(target_os = "macos")]
static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
#[cfg(target_os = "macos")]
pub(super) fn host_nanos(host: u64) -> usize {
    TIMEBASE
        .get()
        .map_or(0, |&(n, d)| (host as u128 * n as u128 / d as u128) as usize)
}
