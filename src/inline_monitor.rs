//! Optional parallel monitor. One dry feed still goes through the provider's
//! normal device for calls. Only physical playback routes may switch to the
//! in-process copy. Never send that copy back through the same processor.
use super::*;
use crate::devices::ResolvedAudioDevices;
use crate::direct_monitor::{address, advertises, data_property, device_id};
use crate::inline_loader::{self, Processor};
use objc2_core_audio::*;
use objc2_core_foundation::{CFRetained, CFString};
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

fn words(id: u32, selector: u32, output: bool, buf: &mut [u32]) -> Option<usize> {
    let mut addr = address(selector);
    if output {
        addr.mScope = kAudioObjectPropertyScopeOutput;
    }
    let mut size = size_of_val(buf) as u32;
    // SAFETY: callers use UInt32 scalars or arrays and the full writable capacity.
    let err = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(buf.as_mut_ptr())?.cast(),
        )
    };
    (err == 0 && size.is_multiple_of(4) && size as usize <= size_of_val(buf))
        .then_some(size as usize / 4)
}

fn scalar(id: u32, selector: u32) -> Option<u32> {
    let mut value = [0];
    (words(id, selector, false, &mut value)? == 1).then_some(value[0])
}

// Device.owner is often the HAL system object. Get the actual provider from
// the plugin's own device list instead of trusting a name or UID prefix.
fn provider(device: u32) -> Option<String> {
    let mut plugins = [0; 256];
    let n = words(
        kAudioObjectSystemObject as u32,
        kAudioHardwarePropertyPlugInList,
        false,
        &mut plugins,
    )?;
    for &plugin in &plugins[..n] {
        let mut devices = [0; 256];
        let Some(n) = words(plugin, kAudioPlugInPropertyDeviceList, false, &mut devices) else {
            continue;
        };
        if !devices[..n].contains(&device) {
            continue;
        }
        let mut ptr: *mut CFString = null_mut();
        let mut bytes = size_of_val(&ptr) as u32;
        // SAFETY: piid returns a retained CFStringRef for a HAL plugin.
        let err = unsafe {
            AudioObjectGetPropertyData(
                plugin,
                NonNull::from(&address(kAudioPlugInPropertyBundleID)),
                0,
                null(),
                NonNull::from(&mut bytes),
                NonNull::from(&mut ptr).cast(),
            )
        };
        if err != 0 || bytes as usize != size_of_val(&ptr) {
            return None;
        }
        return Some(unsafe { CFRetained::from_raw(NonNull::new(ptr)?) }.to_string());
    }
    None
}

fn transport(id: u32) -> Option<u32> {
    scalar(id, kAudioDevicePropertyTransportType)
}

fn physical(dev: &Device) -> bool {
    dev.id()
        .ok()
        .and_then(|uid| device_id(uid.id()))
        .and_then(transport)
        .is_some_and(|kind| {
            kind != kAudioDeviceTransportTypeUnknown
                && kind != kAudioDeviceTransportTypeVirtual
                && kind != kAudioDeviceTransportTypeAggregate
        })
}

// A call reading the virtual mic must not disable monitoring. Only other
// writers to the bridge can add audio missing from our local pre-mix.
fn exclusive_writer(id: u32) -> Option<bool> {
    let mut processes = [0; 1024];
    let n = words(
        kAudioObjectSystemObject as u32,
        kAudioHardwarePropertyProcessObjectList,
        false,
        &mut processes,
    )?;
    if n == 0 || n == processes.len() {
        return None;
    }
    for &process in &processes[..n] {
        if scalar(process, kAudioProcessPropertyIsRunningOutput)? == 0
            || scalar(process, kAudioProcessPropertyPID)? == std::process::id()
        {
            continue;
        }
        let mut outputs = [0; 128];
        let count = words(process, kAudioProcessPropertyDevices, true, &mut outputs)?;
        if count == outputs.len() || outputs[..count].contains(&id) {
            return Some(false);
        }
    }
    Some(true)
}

const MAX_PARAMS: usize = 64;
// A full SPSC control queue, a newly detected writer, or a stalled mic must
// revoke the local signal even if the source callback never runs again.
// Each resumed session has a fresh token. Old queued values cannot reactivate it.
struct Gate {
    origin: Instant,
    allowed: AtomicU64,
    rendered: AtomicU64,
    heartbeat: AtomicU64,
    timeout_ms: u64,
    selected: AtomicU64,
    trace: bool,
    blocks: AtomicUsize,
    short: AtomicUsize,
    surplus: AtomicUsize,
}

impl Gate {
    fn new(period: usize, rate: u32) -> Self {
        Self {
            origin: Instant::now(),
            allowed: 0.into(),
            rendered: 0.into(),
            heartbeat: 0.into(),
            selected: 0.into(),
            trace: tracing::enabled!(tracing::Level::TRACE),
            blocks: 0.into(),
            short: 0.into(),
            surplus: 0.into(),
            timeout_ms: (period as u64 * 4000 / rate as u64).max(20),
        }
    }

    fn now(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }

    fn live(&self) -> bool {
        let token = self.allowed.load(Ordering::Acquire);
        token != 0
            && token == self.rendered.load(Ordering::Acquire)
            && self
                .now()
                .saturating_sub(self.heartbeat.load(Ordering::Relaxed))
                <= self.timeout_ms
    }
}

#[derive(Clone, Copy)]
struct Parameters {
    token: u64,
    bytes: [u8; MAX_PARAMS],
    len: usize,
    at: Instant,
}

impl Parameters {
    fn new(bytes: &[u8]) -> Self {
        let mut p = Self {
            token: 0,
            bytes: [0; MAX_PARAMS],
            len: bytes.len(),
            at: Instant::now(),
        };
        p.bytes[..bytes.len()].copy_from_slice(bytes);
        p
    }
}

pub(super) struct Control {
    id: u32,
    alias: String,
    selector: u32,
    params: HeapProd<Parameters>,
    gate: Arc<Gate>,
    last: bool,
    session: u64,
}

impl Control {
    pub(super) fn refresh(&mut self) -> bool {
        // A process may disappear between the list and its properties.
        // Retry a torn inventory once before handing over to the HAL feed.
        let exclusive = exclusive_writer(self.id).or_else(|| exclusive_writer(self.id));
        let data = if exclusive == Some(true) {
            data_property(self.id, self.selector, MAX_PARAMS).unwrap_or_default()
        } else {
            Vec::new()
        };
        self.publish(&data);
        let live = self.gate.live() && self.gate.selected.load(Ordering::Acquire) == self.session;
        if live != self.last {
            tracing::info!(
                alias = self.alias,
                live,
                ?exclusive,
                params = data.len(),
                "inline monitor"
            );
            self.last = live;
        }
        live
    }

    pub(super) fn report(&self) {
        if self.gate.trace {
            tracing::trace!(
                alias = self.alias,
                blocks = self.gate.blocks.swap(0, Ordering::Relaxed),
                short_frames = self.gate.short.swap(0, Ordering::Relaxed),
                queued_frames = self.gate.surplus.swap(0, Ordering::Relaxed),
                "inline playback"
            );
        }
    }

    fn publish(&mut self, data: &[u8]) {
        if self.gate.allowed.load(Ordering::Acquire) == 0 {
            self.session = self.session.wrapping_add(1).max(1);
        }
        let mut p = Parameters::new(data);
        p.token = self.session;
        let token = if !data.is_empty() && self.params.try_push(p).is_ok() {
            self.session
        } else {
            0
        };
        self.gate.allowed.store(token, Ordering::Release);
    }
}

pub(super) trait Render {
    fn process(&mut self, samples: &mut [f32], params: &[u8]);
    fn latency_frames(&self) -> usize;
}

impl Render for Processor {
    fn process(&mut self, samples: &mut [f32], params: &[u8]) {
        Processor::process(self, samples, params)
    }
    fn latency_frames(&self) -> usize {
        Processor::latency_frames(self)
    }
}

pub(super) struct Tap<P = Processor> {
    processor: P,
    session: u64,
    warmup: usize,
    scratch: Vec<f32>,
    channels: usize,
    incoming: Vec<RouteMixMeta>,
    limiter: bool,
    outputs: Vec<RouteProducer>,
    params: HeapCons<Parameters>,
    current: Parameters,
    gate: Arc<Gate>,
}

fn premix(
    input: &[f32],
    width: usize,
    out: &mut [f32],
    channels: usize,
    routes: &[RouteMixMeta],
    limiter: bool,
) {
    out.fill(0.);
    for meta in routes {
        mix_route_interleaved(
            input,
            width,
            out,
            channels,
            &meta.from_channels,
            &meta.to_channels,
            meta.gain,
        );
    }
    if limiter {
        hard_limit_buffer(out);
    }
}

impl<P: Render> Tap<P> {
    pub(super) fn period(&self, frames: usize) {
        for output in &self.outputs {
            output.period(frames);
        }
    }

    pub(super) fn push(&mut self, input: &[f32], width: usize, meters: &StreamMeters) {
        // One control producer, no locks or heap traffic in this callback.
        for _ in 0..self.params.occupied_len() {
            if let Some(p) = self.params.try_pop() {
                self.current = p;
            }
        }
        let p = &self.current;
        let token = self.gate.allowed.load(Ordering::Acquire);
        if token == 0 || p.token != token || p.at.elapsed() > Duration::from_millis(400) {
            if self.session != 0 {
                self.gate.rendered.store(0, Ordering::Release);
                self.processor.process(&mut self.scratch, &[]);
                self.session = 0;
            }
            return;
        }
        let stalled = self.gate.rendered.load(Ordering::Acquire) == token && !self.gate.live();
        if self.session != token || stalled {
            self.gate.rendered.store(0, Ordering::Release);
            if self.session != 0 {
                self.processor.process(&mut self.scratch, &[]);
            }
            self.session = token;
            self.warmup = self.processor.latency_frames();
        }
        for chunk in input.chunks(self.scratch.len() / self.channels * width) {
            let dst = &mut self.scratch[..chunk.len() / width * self.channels];
            premix(
                chunk,
                width,
                dst,
                self.channels,
                &self.incoming,
                self.limiter,
            );
            self.processor.process(dst, &p.bytes[..p.len]);
            if self.warmup > 0 {
                self.warmup = self.warmup.saturating_sub(dst.len() / self.channels);
                continue;
            }
            for output in &mut self.outputs {
                let written = output.producer.push_slice(dst);
                if written < dst.len() {
                    meters.dropped((dst.len() - written) / self.channels);
                }
            }
            self.gate
                .heartbeat
                .store(self.gate.now(), Ordering::Relaxed);
            self.gate.rendered.store(token, Ordering::Release);
        }
    }
}

pub(super) struct Alternate {
    pub(super) index: usize,
    other: ConsumerEntry,
    gate: Arc<Gate>,
    inline: bool,
    standby_len: usize,
    idle_frames: usize,
}

impl Alternate {
    pub(super) fn select(&mut self, route: &mut ConsumerEntry, frames: usize) {
        // A standby device that stops producing must not replay cached audio.
        if self.inline && self.other.consumer.occupied_len() == self.standby_len {
            self.idle_frames = self.idle_frames.saturating_add(frames);
            let period = self.other.input_frames.load(Ordering::Relaxed).max(frames);
            if self.idle_frames > period.saturating_mul(2) {
                self.other.consumer.skip(self.standby_len);
            }
        } else {
            self.idle_frames = 0;
        }
        let requested = self.gate.live();
        if requested != self.inline
            && (!requested || self.other.consumer.occupied_len() >= frames * route.channels)
        {
            std::mem::swap(route, &mut self.other);
            self.inline = requested;
            route.surplus_blocks = 0;
            retain_period(route, frames);
            // A short ramp suppresses a hard edge on timeline changes.
            let (first, second) = route.consumer.as_mut_slices();
            let len = frames.min(16);
            for (i, x) in first
                .iter_mut()
                .chain(second)
                .take(len * route.channels)
                .enumerate()
            {
                *x *= (1 + i / route.channels) as f32 / len as f32;
            }
        }
        if self.inline {
            // A sink can sleep across a revocation and reacquisition.
            let token = self.gate.rendered.load(Ordering::Acquire);
            if self.gate.selected.load(Ordering::Relaxed) != token {
                self.gate.selected.store(token, Ordering::Release);
            }
        }
        if self.inline && self.gate.trace {
            let queued = route.consumer.occupied_len() / route.channels;
            self.gate.blocks.fetch_add(1, Ordering::Relaxed);
            self.gate
                .short
                .fetch_add(frames.saturating_sub(queued), Ordering::Relaxed);
            self.gate
                .surplus
                .fetch_add(queued.saturating_sub(frames), Ordering::Relaxed);
        }
        if self.inline || requested {
            retain_period(&mut self.other, frames);
            self.standby_len = self.other.consumer.occupied_len();
        } else {
            let available = self.other.consumer.occupied_len();
            self.other.consumer.skip(available);
        }
    }
}

// A 480-frame standby burst must last across 32 callbacks at 15 frames.
// Keep its latest period so a takeover does not have to await the next burst.
fn retain_period(route: &mut ConsumerEntry, frames: usize) {
    let keep = frames.max(route.input_frames.load(Ordering::Relaxed));
    let queued = route.consumer.occupied_len() / route.channels;
    if queued > keep {
        route.consumer.skip((queued - keep) * route.channels);
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) taps: HashMap<String, Vec<Tap>>,
    pub(super) returns: HashMap<usize, Alternate>,
    pub(super) controls: Vec<Control>,
}

impl Plan {
    pub(super) fn discover(
        plan: &ValidatedConfig,
        devices: &ResolvedAudioDevices,
        budget: &mut usize,
    ) -> Self {
        let mut result = Self::default();
        for dev in devices.devices.values() {
            let (Some(input), Some(output), Some(rx), Some(tx)) = (
                &dev.input,
                &dev.output,
                &dev.input_config,
                &dev.output_config,
            ) else {
                continue;
            };
            let alias = &dev.alias;
            let enabled = || {
                plan.routes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| devices.route_enabled(*i))
            };
            let incoming: Vec<_> = enabled()
                .filter(|(_, r)| &r.to == alias)
                .map(|(_, r)| r)
                .collect();
            let Some(first) = incoming.first() else {
                continue;
            };
            let source = &first.from;
            if source == alias
                || incoming.iter().any(|r| &r.from != source)
                || rx.config.channels() != tx.config.channels()
                || rx.config.sample_format() != SampleFormat::F32
                || tx.config.sample_format() != SampleFormat::F32
                || rx.config.sample_rate() != tx.config.sample_rate()
            {
                continue;
            }
            let dev_in = &devices.devices[source];
            let Some(src) = dev_in.input_config.as_ref() else {
                continue;
            };
            let (Ok(uid), Ok(dest)) = (input.id(), output.id()) else {
                continue;
            };
            if uid != dest || !dev_in.input.as_ref().is_some_and(physical) {
                continue;
            }
            if devices.devices.values().any(|d| {
                &d.alias != alias
                    && [&d.input, &d.output]
                        .into_iter()
                        .flatten()
                        .any(|d| d.id().ok().as_ref() == Some(&uid))
            }) {
                continue;
            }
            let outgoing: Vec<_> = enabled()
                .filter(|(_, r)| {
                    &r.from == alias && devices.devices[&r.to].output.as_ref().is_some_and(physical)
                })
                .collect();
            if outgoing.is_empty() {
                continue;
            }
            let Some(id) = device_id(uid.id()) else {
                continue;
            };
            if transport(id) != Some(kAudioDeviceTransportTypeVirtual) {
                continue;
            }
            let Some(bundle) = provider(id) else { continue };
            let channels = rx.config.channels() as usize;
            let frames = src.frames as usize;
            let Some(mut left) = budget.checked_sub(frames * channels) else {
                continue;
            };
            let Some(processor) = inline_loader::load(
                uid.id(),
                &bundle,
                rx.config.sample_rate(),
                channels as u32,
                src.frames,
            ) else {
                continue;
            };
            let selector = processor.selector();
            if !advertises(id, selector) {
                continue;
            }
            let gate = Arc::new(Gate::new(frames, src.config.sample_rate()));
            let mut outputs = Vec::new();
            for (i, r) in outgoing {
                let sink = devices.devices[&r.to].output_config.as_ref().unwrap();
                let period = src
                    .frames
                    .max(sink.frames)
                    .max(plan.config.engine.buffer_size);
                let Ok(capacity) = route_capacity(
                    period as usize,
                    channels,
                    sink.config.channels() as usize,
                    &mut left,
                ) else {
                    continue;
                };
                let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
                let input_frames = Arc::new(AtomicUsize::new(0));
                outputs.push(RouteProducer {
                    producer,
                    input_frames: input_frames.clone(),
                });
                result.returns.insert(
                    i,
                    Alternate {
                        index: 0,
                        other: ConsumerEntry {
                            consumer,
                            channels,
                            input_frames,
                            surplus_blocks: 0,
                        },
                        gate: gate.clone(),
                        inline: false,
                        standby_len: 0,
                        idle_frames: 0,
                    },
                );
            }
            if outputs.is_empty() {
                continue;
            }
            *budget = left;
            let (tx, rx) = HeapRb::<Parameters>::new(4).split();
            let mut control = Control {
                id,
                alias: alias.clone(),
                selector,
                params: tx,
                gate: gate.clone(),
                last: false,
                session: 0,
            };
            control.refresh();
            tracing::debug!(alias, bundle, "loaded inline monitor provider");
            result.controls.push(control);
            result.taps.entry(source.clone()).or_default().push(Tap {
                processor,
                scratch: vec![0.; frames * channels],
                channels,
                incoming: incoming.into_iter().map(RouteMixMeta::from).collect(),
                limiter: plan.device_by_name(alias).is_some_and(|d| d.limiter),
                outputs,
                params: rx,
                current: Parameters::new(&[]),
                gate,
                session: 0,
                warmup: 0,
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestProcessor {
        resets: usize,
    }
    impl Render for TestProcessor {
        fn latency_frames(&self) -> usize {
            2
        }
        fn process(&mut self, samples: &mut [f32], params: &[u8]) {
            if params.is_empty() {
                self.resets += 1;
                samples.fill(0.);
            } else {
                for x in samples {
                    *x *= params[0] as f32;
                }
            }
        }
    }
    fn stream(capacity: usize) -> (RouteProducer, ConsumerEntry) {
        let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
        let input_frames = Arc::new(AtomicUsize::new(0));
        (
            RouteProducer {
                producer,
                input_frames: input_frames.clone(),
            },
            ConsumerEntry {
                consumer,
                input_frames,
                channels: 1,
                surplus_blocks: 0,
            },
        )
    }
    fn setup() -> (Control, Tap<TestProcessor>, ConsumerEntry) {
        let (tx, rx) = HeapRb::<Parameters>::new(4).split();
        let gate = Arc::new(Gate::new(15, 48_000));
        let (a, b) = stream(1024);
        (
            Control {
                id: 0,
                alias: "test".into(),
                selector: 0,
                params: tx,
                gate: gate.clone(),
                last: false,
                session: 0,
            },
            Tap {
                processor: TestProcessor { resets: 0 },
                session: 0,
                warmup: 0,
                scratch: vec![0.; 2],
                channels: 1,
                incoming: vec![
                    RouteMixMeta {
                        from_channels: vec![1, 2],
                        to_channels: vec![1, 1],
                        gain: 0.5,
                    },
                    RouteMixMeta {
                        from_channels: vec![1],
                        to_channels: vec![1],
                        gain: 0.,
                    },
                ],
                limiter: true,
                outputs: vec![a],
                params: rx,
                current: Parameters::new(&[]),
                gate,
            },
            b,
        )
    }
    fn meter() -> StreamMeters {
        StreamMeters::new(&MeterBank::empty(), "test", 2, 2)
    }

    #[test]
    fn parallel_mix_applies_maps_gain_limiter_once_and_fans_out() {
        let (mut ctl, mut tap, mut left) = setup();
        let (right, mut other) = stream(1024);
        tap.outputs.push(right);
        ctl.publish(&[2]);
        let dry = [0.25, 0.75, 2., 4.];
        let meters = meter();
        tap.period(480);
        tap.push(&dry, 2, &meters);
        assert!(!ctl.gate.live()); // processor warm-up uses standby
        tap.push(&dry, 2, &meters);
        assert!(ctl.gate.live());
        assert_eq!(dry, [0.25, 0.75, 2., 4.]);
        for r in [&mut left, &mut other] {
            assert_eq!(r.input_frames.load(Ordering::Relaxed), 480);
            let mut samples = [0.; 2];
            assert_eq!(r.consumer.pop_slice(&mut samples), 2);
            assert_eq!(samples, [1., 2.]);
        }
        ctl.publish(&[]);
        assert!(!ctl.gate.live());
        tap.push(&dry, 2, &meters);
        assert!(left.consumer.is_empty());
        assert_eq!(tap.processor.resets, 1);
    }

    #[test]
    fn full_queue_cannot_override_revocation_or_restart_old_histories() {
        let (mut ctl, mut tap, mut dst) = setup();
        let meters = meter();
        for _ in 0..5 {
            ctl.publish(&[1]);
        }
        tap.push(&[1.; 8], 2, &meters);
        assert!(dst.consumer.is_empty());
        ctl.publish(&[2]);
        tap.push(&[1.; 8], 2, &meters);
        assert_eq!(dst.consumer.try_pop(), Some(2.));
        assert_eq!(dst.consumer.try_pop(), Some(2.));
        ctl.publish(&[]);
        ctl.publish(&[3]);
        tap.push(&[1.; 4], 2, &meters);
        assert!(dst.consumer.is_empty());
        assert_eq!(tap.processor.resets, 1);
        tap.push(&[1.; 4], 2, &meters);
        assert_eq!(dst.consumer.try_pop(), Some(3.));
        tap.current.at -= Duration::from_secs(1);
        tap.push(&[1.; 4], 2, &meters);
        assert!(!ctl.gate.live());
        assert_eq!(tap.processor.resets, 2);
    }

    #[test]
    fn stalled_source_restarts_processor_before_playback() {
        let (mut ctl, mut tap, mut dst) = setup();
        let meters = meter();
        ctl.publish(&[1]);
        tap.push(&[1.; 8], 2, &meters);
        assert_eq!(dst.consumer.skip(2), 2);
        // Advance the shared test clock without sleeping on the test thread.
        let mut clock = Gate::new(15, 48_000);
        clock.origin -= Duration::from_millis(70);
        clock.allowed.store(ctl.session, Ordering::Release);
        clock.rendered.store(ctl.session, Ordering::Release);
        tap.gate = Arc::new(clock);
        assert!(!tap.gate.live());
        tap.push(&[0.25; 4], 2, &meters);
        assert_eq!(tap.processor.resets, 1);
        assert!(dst.consumer.is_empty());
        tap.push(&[0.25; 4], 2, &meters);
        assert_eq!(dst.consumer.try_pop(), Some(0.25));
    }

    #[test]
    fn switch_keeps_one_burst_and_never_sums_both_paths() {
        let (mut ctl, mut tap, wet) = setup();
        let (mut dry, mut normal) = stream(2048);
        dry.period(480);
        let mut alt = Alternate {
            index: 0,
            other: wet,
            gate: ctl.gate.clone(),
            inline: false,
            standby_len: 0,
            idle_frames: 0,
        };
        let meters = meter();
        ctl.publish(&[2]);
        tap.period(15);
        tap.push(&[0.25; 34], 2, &meters);
        dry.producer.push_slice(&[0.75; 960]);
        alt.select(&mut normal, 15);
        assert!(alt.inline);
        assert_eq!(normal.consumer.occupied_len(), 15);
        assert_eq!(alt.other.consumer.occupied_len(), 480);
        let mut block = [0.; 15];
        normal.consumer.pop_slice(&mut block);
        assert_eq!(block[14], 0.5);
        ctl.publish(&[]);
        alt.select(&mut normal, 15);
        assert!(!alt.inline);
        normal.consumer.pop_slice(&mut block);
        assert_eq!(block[14], 0.75);
    }
}
