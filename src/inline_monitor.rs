//! Optional parallel monitor. One dry feed still goes through the provider's
//! normal device for calls. Physical playback and terminal AudioRouter mixes
//! can share the in-process copy. Never feed it back to the processor.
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
    scoped_words(
        id,
        selector,
        if output {
            kAudioObjectPropertyScopeOutput
        } else {
            kAudioObjectPropertyScopeGlobal
        },
        buf,
    )
}
fn scoped_words(id: u32, selector: u32, scope: u32, buf: &mut [u32]) -> Option<usize> {
    if id == 0 {
        return None;
    }
    let mut addr = address(selector);
    addr.mScope = scope;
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
pub(crate) fn provider(device: u32) -> Option<String> {
    if device == 0 {
        return None;
    }
    if let Some(owner) = crate::direct_monitor::managed_owner(device) {
        return Some(owner);
    }
    // AirPlay alone can expose more than 512 plug-ins. A fixed buffer
    // silently drops later providers, including Koe. Control thread only.
    let system = kAudioObjectSystemObject as u32;
    let selector = kAudioHardwarePropertyPlugInList;
    let mut bytes = 0u32;
    // SAFETY: this property has no qualifier and writes one byte count.
    let err = unsafe {
        AudioObjectGetPropertyDataSize(
            system,
            NonNull::from(&address(selector)),
            0,
            null(),
            NonNull::from(&mut bytes),
        )
    };
    if err != 0 || !bytes.is_multiple_of(4) || bytes == 0 {
        return None;
    }
    let mut plugins = vec![0; bytes as usize / 4 + 1];
    let n = words(system, selector, false, &mut plugins)?;
    if n == plugins.len() {
        return None;
    }
    let mut owner = None;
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
        let bundle = unsafe { CFRetained::from_raw(NonNull::new(ptr)?) }.to_string();
        if owner.replace(bundle).is_some() {
            return None;
        }
    }
    owner
}

fn transport(id: u32) -> Option<u32> {
    scalar(id, kAudioDevicePropertyTransportType)
}

pub(crate) fn virtual_transport(id: u32) -> bool {
    transport(id) == Some(kAudioDeviceTransportTypeVirtual)
}

// DM02 shifts the device clock for *all* clients; unlike Inline, even
// another reader makes a new request unsafe. Unknown topology fails closed.
pub(crate) fn exclusive_device(id: u32) -> Option<bool> {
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
    ownership(
        id,
        &processes[..n],
        scalar,
        |process, scope, list| scoped_words(process, kAudioProcessPropertyDevices, scope, list),
        transport,
    )
}

fn ownership(
    id: u32,
    processes: &[u32],
    scalar: impl Fn(u32, u32) -> Option<u32>,
    devices: impl Fn(u32, u32, &mut [u32]) -> Option<usize>,
    transport: impl Fn(u32) -> Option<u32>,
) -> Option<bool> {
    let mut own = [false; 2];
    for &pid_object in processes {
        let pid = scalar(pid_object, kAudioProcessPropertyPID)?;
        for (direction, flag) in [
            kAudioProcessPropertyIsRunningInput,
            kAudioProcessPropertyIsRunningOutput,
        ]
        .into_iter()
        .enumerate()
        {
            if scalar(pid_object, flag)? == 0 {
                continue;
            }
            let mut list = [0; 128];
            let scope = if direction == 0 {
                kAudioObjectPropertyScopeInput
            } else {
                kAudioObjectPropertyScopeOutput
            };
            let count = devices(pid_object, scope, &mut list)?;
            if count == 0 || count == list.len() {
                return None;
            }
            for &dev in &list[..count] {
                if dev == id {
                    if pid != std::process::id() {
                        return Some(false);
                    }
                    own[direction] = true;
                } else {
                    let kind = transport(dev)?;
                    if kind == kAudioDeviceTransportTypeAggregate
                        || kind == kAudioDeviceTransportTypeUnknown
                    {
                        return None;
                    }
                }
            }
        }
    }
    (own == [true, true]).then_some(true)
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

fn terminal_mix<'a>(
    uid: &str,
    bundle: Option<&str>,
    mut inputs: impl Iterator<Item = Option<&'a str>>,
) -> bool {
    bundle.is_some_and(|driver| crate::distribution::mac::builtin_mix(uid, driver))
        // Check physical identities, including other aliases of this sink.
        // Fail closed if an input disappeared during discovery.
        && inputs.all(|id| id.is_some_and(|id| id != uid))
}

// Discover and retain exactly the same set of eligible returns. Keep physical
// playback first so a tight alternate-buffer budget never displaces it.
fn inline_returns(
    plan: &ValidatedConfig,
    devices: &ResolvedAudioDevices,
    alias: &str,
    effect: bool,
) -> Vec<usize> {
    let mut physical_returns = Vec::new();
    let mut mixes = Vec::new();
    let signed_mix = std::cell::OnceCell::new();
    for (i, r) in plan.routes.iter().enumerate() {
        if r.from != alias || !devices.route_enabled(i) {
            continue;
        }
        let Some(output) = devices.devices[&r.to].output.as_ref() else {
            continue;
        };
        if physical(output) {
            physical_returns.push(i);
            continue;
        }
        if !effect {
            continue;
        }
        let Ok(uid) = output.id() else {
            continue;
        };
        let Some(id) = device_id(uid.id()) else {
            continue;
        };
        if transport(id) != Some(kAudioDeviceTransportTypeVirtual) {
            continue;
        }
        let inputs: Vec<_> = devices
            .devices
            .values()
            .filter_map(|d| d.input.as_ref())
            .map(|input| input.id().ok())
            .collect();
        if terminal_mix(
            uid.id(),
            provider(id).as_deref(),
            inputs.iter().map(|id| id.as_ref().map(|id| id.id())),
        ) && *signed_mix.get_or_init(inline_loader::signed_mix_driver)
        {
            mixes.push(i);
        }
    }
    physical_returns.extend(mixes);
    physical_returns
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
    failed: AtomicBool,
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
            failed: false.into(),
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
    source: String,
    returns: Vec<usize>,
    cost: usize,
    id: u32,
    alias: String,
    selector: u32,
    effect: bool,
    endpoint: crate::direct_monitor::Endpoint,
    params: HeapProd<Parameters>,
    gate: Arc<Gate>,
    last: bool,
    session: u64,
}

impl Control {
    pub(super) fn warning(&self) -> Option<String> {
        self.gate.failed.load(Ordering::Acquire).then(|| {
            format!(
                "{}: Inline の処理に失敗したため、処理済みのデバイス入力に切り替えました。",
                self.alias
            )
        })
    }

    pub(super) fn refresh(&mut self) -> bool {
        if self.gate.failed.load(Ordering::Acquire) {
            if self.gate.allowed.swap(0, Ordering::AcqRel) != 0 {
                tracing::error!(
                    alias = self.alias,
                    "inline processor failed; disabled until stream rebuild, using HAL return"
                );
            }
            self.last = false;
            return false;
        }
        // A process may disappear between the list and its properties.
        // Retry a torn inventory once before handing over to the HAL feed.
        #[cfg(feature = "route-profile")]
        let _timer = route_profile::timer("owner_params");
        let exclusive = exclusive_writer(self.id).or_else(|| exclusive_writer(self.id));
        let data = if exclusive == Some(true) {
            if self.selector == 0 {
                Some(Vec::new())
            } else {
                data_property(self.id, self.selector, MAX_PARAMS).filter(|p| p.len() == 8)
            }
        } else {
            None
        };
        #[cfg(feature = "route-profile")]
        if data.is_none() {
            let count = match exclusive {
                None => &route_profile::OWNER_UNKNOWN,
                Some(false) => &route_profile::OWNER_OTHER,
                Some(true) => &route_profile::PARAM_MISSING,
            };
            count.fetch_add(1, Ordering::Relaxed);
        }
        self.publish_valid(data.as_deref());
        let live = self.gate.live() && self.gate.selected.load(Ordering::Acquire) == self.session;
        if live != self.last {
            tracing::info!(
                alias = self.alias,
                live,
                ?exclusive,
                params = data.as_ref().map_or(0, Vec::len),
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

    #[cfg(test)]
    fn publish(&mut self, data: &[u8]) {
        self.publish_valid((!data.is_empty()).then_some(data));
    }
    fn publish_valid(&mut self, data: Option<&[u8]>) {
        let Some(data) = data else {
            self.gate.allowed.store(0, Ordering::Release);
            return;
        };
        if self.gate.allowed.load(Ordering::Acquire) == 0 {
            self.session = self.session.wrapping_add(1).max(1);
        }
        let mut p = Parameters::new(data);
        p.token = self.session;
        let token = if self.params.try_push(p).is_ok() {
            self.session
        } else {
            0
        };
        self.gate.allowed.store(token, Ordering::Release);
    }
}

pub(super) trait Render {
    fn reset(&mut self, scratch: &mut [f32]) {
        self.process(scratch, &[]);
    }
    fn process(&mut self, samples: &mut [f32], params: &[u8]) -> bool;
    fn latency_frames(&self) -> usize;
}

impl Render for Processor {
    fn reset(&mut self, scratch: &mut [f32]) {
        Processor::reset(self, scratch)
    }
    fn process(&mut self, samples: &mut [f32], params: &[u8]) -> bool {
        Processor::process(self, samples, params)
    }
    fn latency_frames(&self) -> usize {
        Processor::latency_frames(self)
    }
}

// Only mirror built-in denoisers. Other output chains still require HAL.
pub(super) fn supports_premix(instance: &audiorouter_core::composite::Instance) -> bool {
    matches!(instance.definition.nodes.as_slice(), [n] if n.builtin.as_deref()==Some("denoise"))
}
pub(super) struct Tap<P = Processor> {
    pre_fx: Option<crate::composite::OutputFx>,
    processor: P,
    session: u64,
    warmup: usize,
    scratch: Vec<f32>,
    channels: usize,
    incoming: Vec<RouteMixMeta>,
    limiter: Option<PeakLimiter>,
    pub(super) outputs: Vec<RouteProducer>,
    params: HeapCons<Parameters>,
    current: Parameters,
    gate: Arc<Gate>,
}

fn premix(input: &[f32], width: usize, out: &mut [f32], channels: usize, routes: &[RouteMixMeta]) {
    out.fill(0.);
    for meta in routes {
        render_route::<true>(
            input,
            width,
            out,
            channels,
            &meta.from_channels,
            &meta.to_channels,
            meta.gain,
        );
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
        if token == 0
            || self.incoming.iter().any(|m| !m.valid())
            || p.token != token
            || p.at.elapsed() > Duration::from_millis(400)
        {
            if self.session != 0 {
                #[cfg(feature = "route-profile")]
                if token != 0 && p.token == token && p.at.elapsed() > Duration::from_millis(400) {
                    route_profile::EXPIRIES.fetch_add(1, Ordering::Relaxed);
                } else {
                    route_profile::REVOKED.fetch_add(1, Ordering::Relaxed);
                }
                self.gate.rendered.store(0, Ordering::Release);
                self.processor.reset(&mut self.scratch);
                self.session = 0;
            }
            return;
        }
        let stalled = self.gate.rendered.load(Ordering::Acquire) == token && !self.gate.live();
        #[cfg(feature = "route-profile")]
        if stalled {
            route_profile::STALLED.fetch_add(1, Ordering::Relaxed);
        }
        if self.session != token || stalled {
            self.gate.rendered.store(0, Ordering::Release);
            // The output may have slept through a token change. Invalidate
            // only old audio, never samples published by this new session.
            for output in &self.outputs {
                output.expire();
            }
            if self.session != 0 {
                self.processor.reset(&mut self.scratch);
            }
            if let Some(limiter) = &mut self.limiter {
                limiter.reset();
            }
            self.session = token;
            self.warmup = self.processor.latency_frames()
                + if self.pre_fx.is_some() {
                    // A discontinuity may leave both the analysis window and
                    // overlap-add tail in the previous session. Discard their
                    // output without rebuilding the engine inside the callback.
                    2 * audiorouter_core::composite::DENOISE_DELAY
                } else {
                    0
                };
        }
        for chunk in input.chunks(self.scratch.len() / self.channels * width) {
            let dst = &mut self.scratch[..chunk.len() / width * self.channels];
            premix(chunk, width, dst, self.channels, &self.incoming);
            if self.pre_fx.as_mut().is_some_and(|fx| !fx.process(dst)) {
                self.gate.failed.store(true, Ordering::Release);
                self.gate.rendered.store(0, Ordering::Release);
                self.session = 0;
                return;
            }
            if let Some(limiter) = &mut self.limiter {
                limiter.process(dst, self.channels);
            }
            if !self.processor.process(dst, &p.bytes[..p.len]) {
                self.gate.failed.store(true, Ordering::Release);
                self.gate.rendered.store(0, Ordering::Release);
                self.session = 0;
                return;
            }
            if self.warmup > 0 {
                self.warmup = self.warmup.saturating_sub(dst.len() / self.channels);
                continue;
            }
            for output in &mut self.outputs {
                output.publish(dst, self.channels, meters);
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
    pub(super) other: ConsumerEntry,
    gate: Arc<Gate>,
    inline: bool,
    standby_len: usize,
    idle_frames: usize,
}

impl Alternate {
    pub(super) fn restore(&mut self, route: &mut ConsumerEntry) {
        if self.inline {
            std::mem::swap(route, &mut self.other);
            self.inline = false;
        }
    }

    pub(super) fn select(&mut self, route: &mut ConsumerEntry, frames: usize) {
        let _expired = self.other.discard_expired();
        #[cfg(feature = "route-profile")]
        if _expired != 0 {
            self.other
                .input_frames
                .expired_idle
                .fetch_add(_expired, Ordering::Relaxed);
        }
        // A standby device that stops producing must not replay cached audio.
        if self.inline && self.other.consumer.occupied_len() == self.standby_len {
            self.idle_frames = self.idle_frames.saturating_add(frames);
            let period = self.other.input_frames.load(Ordering::Relaxed).max(frames);
            if self.idle_frames > period.saturating_mul(2) {
                let _n = self.other.consumer.skip(self.standby_len);
                #[cfg(feature = "route-profile")]
                self.other
                    .input_frames
                    .standby_skipped
                    .fetch_add(_n / self.other.channels, Ordering::Relaxed);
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
            #[cfg(feature = "route-profile")]
            {
                route.input_frames.switches.fetch_add(1, Ordering::Relaxed);
                self.other
                    .input_frames
                    .switches
                    .fetch_add(1, Ordering::Relaxed);
            }
            route.surplus_blocks = 0;
            retain_period(route, frames, true);
            route.fade_in = true;
            route.fade_fresh(frames);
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
        #[cfg(feature = "route-profile")]
        {
            route.input_frames.standby.store(false, Ordering::Relaxed);
            self.other
                .input_frames
                .standby
                .store(true, Ordering::Relaxed);
            self.other
                .input_frames
                .idle(self.other.consumer.occupied_len() / self.other.channels);
        }
        if self.inline || requested {
            retain_period(&mut self.other, frames, false);
            self.standby_len = self.other.consumer.occupied_len();
        } else {
            let available = self.other.consumer.occupied_len();
            self.other.consumer.skip(available);
            #[cfg(feature = "route-profile")]
            self.other
                .input_frames
                .standby_skipped
                .fetch_add(available / self.other.channels, Ordering::Relaxed);
        }
    }
}

// A 480-frame standby burst must last across 32 callbacks at 15 frames.
// Keep its latest period so a takeover does not have to await the next burst.
fn retain_period(route: &mut ConsumerEntry, frames: usize, _takeover: bool) {
    let keep = frames.max(route.input_frames.load(Ordering::Relaxed));
    let queued = route.consumer.occupied_len() / route.channels;
    if queued > keep {
        route.consumer.skip((queued - keep) * route.channels);
        #[cfg(feature = "route-profile")]
        (if _takeover {
            &route.input_frames.takeover_skipped
        } else {
            &route.input_frames.standby_skipped
        })
        .fetch_add(queued - keep, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) taps: HashMap<String, Vec<Tap>>,
    pub(super) returns: HashMap<usize, Alternate>,
    pub(super) controls: Vec<Control>,
    pub(super) warnings: Vec<String>,
}

fn unique_alias(devices: &ResolvedAudioDevices, alias: &str, uid: &cpal::DeviceId) -> bool {
    !devices.devices.values().any(|d| {
        d.alias != alias
            && [&d.input, &d.output]
                .into_iter()
                .flatten()
                .any(|d| d.id().ok().as_ref() == Some(uid))
    })
}

/// Control and tap order are identical within each source. Alternate order
/// follows the output's enabled routes. Preserve all three as a unit.
#[derive(Default)]
pub(super) struct Retained {
    tap_counts: HashMap<String, usize>,
    aliases: std::collections::HashSet<String>,
    taps: HashMap<String, Vec<usize>>,
    returns: HashMap<usize, usize>,
    previous_returns: std::collections::HashSet<usize>,
}

impl Retained {
    pub(super) fn prepare(
        monitors: &crate::direct_monitor::MonitorPlan,
        engine: &AudioEngine,
        plan: &ValidatedConfig,
        devices: &ResolvedAudioDevices,
        previous: &HashMap<usize, usize>,
        budget: &mut usize,
    ) -> Result<Self, AppError> {
        let mut keep = Self::default();

        let next: HashMap<_, _> = previous.iter().map(|(&new, &old)| (old, new)).collect();
        for control in &engine.inline {
            let alias = &control.alias;
            let pos = keep.tap_counts.entry(control.source.clone()).or_insert(0);
            let index = *pos;
            *pos += 1;
            keep.previous_returns.extend(&control.returns);
            if control.gate.failed.load(Ordering::Acquire)
                || monitors.get(alias) != Some(&control.endpoint)
                || plan.device_by_name(alias).is_none_or(|d| {
                    engine.committed_lease.get(&d.device) != engine.lease_endpoint.get(&d.device)
                })
            {
                continue;
            }
            let same_mix = |r: &crate::validate::ValidatedRoute| &r.to == alias;
            let old_inputs = engine
                .plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| engine.resolved.route_enabled(*i) && same_mix(r))
                .map(|(i, _)| Some(i));
            let new_inputs = plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| devices.route_enabled(*i) && same_mix(r))
                .map(|(i, _)| previous.get(&i).copied());
            if !old_inputs.eq(new_inputs)
                || plan.config.output_fx.get(alias) != engine.plan.config.output_fx.get(alias)
                || plan.device_by_name(alias).map(|d| d.limiter)
                    != engine.plan.device_by_name(alias).map(|d| d.limiter)
            {
                continue;
            }
            let Some(uid) = devices
                .devices
                .get(alias)
                .and_then(|d| d.input.as_ref())
                .and_then(|d| d.id().ok())
            else {
                continue;
            };
            if device_id(uid.id()) != Some(control.id) || !unique_alias(devices, alias, &uid) {
                continue;
            }
            let eligible = inline_returns(plan, devices, alias, control.effect);
            if eligible.len() != control.returns.len()
                || !control
                    .returns
                    .iter()
                    .all(|i| next.get(i).is_some_and(|j| eligible.contains(j)))
            {
                continue;
            }
            *budget = budget
                .checked_sub(control.cost)
                .ok_or_else(|| AppError::config("insufficient memory for inline routes"))?;
            keep.aliases.insert(alias.clone());
            keep.taps
                .entry(control.source.clone())
                .or_default()
                .push(index);
            for &i in &control.returns {
                keep.returns.insert(next[&i], i);
            }
        }
        Ok(keep)
    }

    pub(super) fn taps(&self, alias: &str, added: Vec<Tap>) -> Rewire<Tap> {
        let indices = self.taps.get(alias).map_or(&[][..], Vec::as_slice);
        // Only selected indices and their relative order are needed; use the
        // actual previous tap count for swap_remove when some taps disappear.
        Rewire::new(
            self.tap_counts.get(alias).copied().unwrap_or(0),
            indices
                .iter()
                .copied()
                .map(Err)
                .chain(added.into_iter().map(Ok)),
        )
    }

    pub(super) fn alternates(
        &self,
        old: &[usize],
        new: &[usize],
        added: &mut HashMap<usize, Alternate>,
    ) -> (bool, impl FnMut(&mut OutputState) + Send + use<>) {
        let previous: Vec<_> = old
            .iter()
            .filter(|i| self.previous_returns.contains(i))
            .collect();
        let mut indices = Vec::new();
        let mut retained = vec![false; previous.len()];
        let mut edit = Rewire::new(
            previous.len(),
            new.iter().enumerate().filter_map(|(index, i)| {
                let entry = if let Some(old) = self.returns.get(i) {
                    let pos = previous.iter().position(|&r| r == old).unwrap();
                    retained[pos] = true;
                    Err(pos)
                } else {
                    Ok(added.remove(i)?)
                };
                indices.push(index);
                Some(entry)
            }),
        );
        (edit.unchanged, move |state: &mut OutputState| {
            for (alt, &keep) in state.alternates.iter_mut().zip(&retained) {
                if !keep {
                    alt.restore(&mut state.consumers[alt.index]);
                }
            }
            edit.apply(&mut state.alternates);
            for (alt, &index) in state.alternates.iter_mut().zip(&indices) {
                alt.index = index;
            }
        })
    }

    pub(super) fn commit(self, controls: &mut Vec<Control>, added: Vec<Control>) {
        let next: HashMap<_, _> = self
            .returns
            .into_iter()
            .map(|(new, old)| (old, new))
            .collect();
        controls.retain_mut(|c| {
            if !self.aliases.contains(&c.alias) {
                return false;
            }
            for i in &mut c.returns {
                *i = next[i];
            }
            true
        });
        controls.extend(added);
    }
}

impl Plan {
    pub(super) fn discover(
        monitors: &crate::direct_monitor::MonitorPlan,
        controls: &crate::provider::RouteControls,
        plan: &ValidatedConfig,
        devices: &ResolvedAudioDevices,
        budget: &mut usize,
        keep: &Retained,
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
            if keep.aliases.contains(alias) {
                continue;
            }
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
            if incoming.iter().any(|r| r.composite.is_some())
                || enabled().any(|(_, r)| &r.from == alias && r.composite.is_some())
                || source == alias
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
            if !unique_alias(devices, alias, &uid) {
                continue;
            }
            let Some(endpoint) = monitors
                .get(alias)
                .filter(|e| e.inline && e.uid == uid.id())
            else {
                continue;
            };
            let id = endpoint.id;
            let bundle = &endpoint.driver;
            let channels = rx.config.channels() as usize;
            let frames = src.frames as usize;
            let Some(mut left) = budget.checked_sub(frames * channels) else {
                continue;
            };
            let Some(processor) = inline_loader::load(
                uid.id(),
                bundle,
                rx.config.sample_rate(),
                channels as u32,
                src.frames,
            ) else {
                if crate::distribution::mac::fixed_effect(uid.id(), bundle) {
                    result.warnings.push(format!("{alias}: Koe の Inline を利用できません。Koe.app 0.6 以降と署名を確認してください。"));
                    tracing::warn!(
                        alias,
                        bundle,
                        "Koe CLAP unavailable; check Koe.app version and signature. Using the HAL return"
                    );
                }
                continue;
            };
            let effect = !matches!(&processor, Processor::Loopback);
            let outgoing = inline_returns(plan, devices, alias, effect);
            if outgoing.is_empty() {
                continue;
            }
            let selector = processor.selector();
            if selector != 0 && !advertises(id, selector) {
                continue;
            }
            let gate = Arc::new(Gate::new(frames, src.config.sample_rate()));
            let mut outputs = Vec::new();
            let mut returns = Vec::new();
            for i in outgoing {
                let r = &plan.routes[i];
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
                #[cfg(feature = "route-profile")]
                let input_frames = route_profile::register(i, source, &r.to, true, capacity);
                #[cfg(not(feature = "route-profile"))]
                let input_frames = Arc::new(RoutePeriod::default());
                outputs.push(RouteProducer {
                    lost: 0,
                    producer,
                    input_frames: input_frames.clone(),
                });
                returns.push(i);
                result.returns.insert(
                    i,
                    Alternate {
                        index: 0,
                        other: ConsumerEntry {
                            consumer,
                            channels,
                            input_frames,
                            surplus_blocks: 0,
                            jitter_hold: 0,
                            zero: None,
                            fade_in: false,
                            digital_loopback: false,
                            priming: false,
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
            let pre_fx = if let Some(fx) = plan.config.output_fx.get(alias) {
                if !supports_premix(fx) {
                    continue;
                }
                let Ok(prepared) =
                    crate::composite::OutputFx::prepare(fx, frames, channels, &mut left, &mut 0)
                else {
                    result.warnings.push(format!(
                        "{alias}: Inline FX の準備に失敗しました。HAL を使用します。"
                    ));
                    continue;
                };
                Some(prepared)
            } else {
                None
            };
            let cost = *budget - left;
            *budget = left;
            let rx_rate = rx.config.sample_rate();
            let (tx, rx) = HeapRb::<Parameters>::new(4).split();
            let mut control = Control {
                source: source.clone(),
                returns,
                cost,
                id,
                alias: alias.clone(),
                selector,
                effect,
                endpoint: endpoint.clone(),
                params: tx,
                gate: gate.clone(),
                last: false,
                session: 0,
            };
            control.refresh();
            tracing::info!(
                alias,
                bundle,
                frames,
                latency = processor.latency_frames(),
                backend = if effect { "CLAP" } else { "Loopback" },
                "loaded inline monitor provider"
            );
            result.controls.push(control);
            result.taps.entry(source.clone()).or_default().push(Tap {
                pre_fx,
                processor,
                scratch: vec![0.; frames * channels],
                channels,
                incoming: incoming
                    .into_iter()
                    .map(|r| RouteMixMeta::guarded(r, plan, controls))
                    .collect(),
                limiter: plan
                    .device_by_name(alias)
                    .is_some_and(|d| d.limiter)
                    .then(|| PeakLimiter::new(rx_rate)),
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
        fn process(&mut self, samples: &mut [f32], params: &[u8]) -> bool {
            if params.is_empty() {
                self.resets += 1;
                samples.fill(0.);
            } else {
                for x in samples {
                    *x *= params[0] as f32;
                }
            }
            true
        }
    }
    fn stream(capacity: usize) -> (RouteProducer, ConsumerEntry) {
        let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
        let input_frames = Arc::new(RoutePeriod::default());
        (
            RouteProducer {
                lost: 0,
                producer,
                input_frames: input_frames.clone(),
            },
            ConsumerEntry {
                consumer,
                input_frames,
                channels: 1,
                surplus_blocks: 0,
                jitter_hold: 0,
                zero: None,
                fade_in: false,
                digital_loopback: false,
                priming: false,
            },
        )
    }
    fn setup() -> (Control, Tap<TestProcessor>, ConsumerEntry) {
        let (tx, rx) = HeapRb::<Parameters>::new(4).split();
        let gate = Arc::new(Gate::new(15, 48_000));
        let (a, b) = stream(1024);
        (
            Control {
                source: String::new(),
                returns: Vec::new(),
                cost: 0,
                id: 0,
                alias: "test".into(),
                selector: 0,
                effect: true,
                endpoint: Default::default(),
                params: tx,
                gate: gate.clone(),
                last: false,
                session: 0,
            },
            Tap {
                pre_fx: None,
                processor: TestProcessor { resets: 0 },
                session: 0,
                warmup: 0,
                scratch: vec![0.; 2],
                channels: 1,
                incoming: vec![
                    RouteMixMeta {
                        leased: Default::default(),
                        from_channels: vec![1, 2],
                        to_channels: vec![1, 1],
                        gain: 0.5,
                    },
                    RouteMixMeta {
                        leased: Default::default(),
                        from_channels: vec![1],
                        to_channels: vec![1],
                        gain: 0.,
                    },
                ],
                limiter: Some(PeakLimiter::new(48_000)),
                outputs: vec![a],
                params: rx,
                current: Parameters::new(&[]),
                gate,
            },
            b,
        )
    }
    fn meter() -> StreamMeters {
        StreamMeters::new(&MeterBank::empty(), "test", 2, 2, false)
    }

    #[test]
    fn failed_inline_reports_until_rebuilt() {
        let (mut control, mut tap, _) = setup();
        assert!(control.warning().is_none());
        control.publish(&[1]);
        tap.gate.failed.store(true, Ordering::Release);
        assert!(!control.refresh());
        assert_eq!(tap.gate.allowed.load(Ordering::Acquire), 0);
        assert!(control.warning().unwrap().contains("Inline"));
        tap.push(&[0.; 4], 2, &meter());
        assert!(!tap.gate.live());
    }

    #[test]
    fn direct_requires_both_own_directions_and_no_external_clients() {
        let check = |external, count, target| {
            ownership(
                7,
                &[1, 2],
                |obj, key| {
                    if key == kAudioProcessPropertyPID {
                        Some(if obj == 1 {
                            std::process::id()
                        } else {
                            u32::MAX
                        })
                    } else {
                        Some(u32::from(obj == 1 || key == external))
                    }
                },
                |obj, scope, list| {
                    assert!(
                        scope == kAudioObjectPropertyScopeInput
                            || scope == kAudioObjectPropertyScopeOutput
                    );
                    list[0] = if obj == 1 { 7 } else { target };
                    Some(count)
                },
                |_| Some(kAudioDeviceTransportTypeAggregate),
            )
        };
        assert_eq!(check(0, 1, 7), Some(true));
        assert_eq!(
            check(kAudioProcessPropertyIsRunningInput, 1, 7),
            Some(false)
        );
        assert_eq!(
            check(kAudioProcessPropertyIsRunningOutput, 1, 7),
            Some(false)
        );
        assert_eq!(check(kAudioProcessPropertyIsRunningInput, 1, 8), None);
        assert_eq!(check(0, 0, 7), None);
        assert_eq!(check(0, 128, 7), None);
        assert_eq!(
            ownership(7, &[], |_, _| None, |_, _, _| None, |_| None),
            None
        );
    }

    #[test]
    fn expired_tap_cannot_render_or_revoke_other_uid() {
        let (mut first, mut a, _) = setup();
        let (mut second, mut b, _) = setup();
        a.incoming[0].leased[1] = Some(crate::provider::RouteControl {
            clock: Default::default(),
            shared: false,
        });
        first.publish(&[1]);
        second.publish(&[1]);
        a.push(&[1.; 30], 2, &meter());
        b.push(&[1.; 30], 2, &meter());
        assert_eq!(a.session, 0);
        assert_ne!(b.session, 0);
    }

    #[test]
    fn empty_parameter_session_and_revocation_are_distinct() {
        let (mut control, mut tap, _) = setup();
        control.publish_valid(Some(&[]));
        assert_ne!(control.gate.allowed.load(Ordering::Acquire), 0);
        assert_eq!(tap.params.try_pop().unwrap().len, 0);
        control.publish_valid(None);
        assert_eq!(control.gate.allowed.load(Ordering::Acquire), 0);
    }

    #[test]
    fn virtual_return_requires_verified_terminal_mix() {
        let uid = "dev.amas.virtualmix.0123456789abcdef0123456789abcdef";
        let driver = Some(crate::virtual_devices::BUNDLE_ID);
        let inputs = || {
            [
                Some("mic"),
                Some("Koe_UID"),
                Some("dev.amas.virtualmix.tap.1"),
            ]
            .into_iter()
        };
        assert!(terminal_mix(uid, driver, inputs()));
        assert!(!terminal_mix(uid, Some("unrelated.driver"), inputs()));
        assert!(!terminal_mix(uid, None, inputs()));
        assert!(!terminal_mix("Koe_UID", driver, inputs()));
        assert!(!terminal_mix("dev.amas.virtualmix.tap.1", driver, inputs()));
        assert!(!terminal_mix(uid, driver, inputs().chain([Some(uid)])));
        assert!(!terminal_mix(uid, driver, inputs().chain([None])));
    }

    #[test]
    fn parallel_mix_applies_maps_gain_limiter_once_and_fans_out() {
        let (mut ctl, mut tap, mut left) = setup();
        let (right, mut other) = stream(1024);
        tap.outputs.push(right);
        ctl.publish(&[2]);
        let dry = [2., 4., 0.25, 0.75];
        let meters = meter();
        tap.period(480);
        tap.push(&dry, 2, &meters);
        assert!(!ctl.gate.live()); // processor warm-up uses standby
        tap.push(&dry, 2, &meters);
        assert!(ctl.gate.live());
        assert_eq!(dry, [2., 4., 0.25, 0.75]);
        for r in [&mut left, &mut other] {
            assert_eq!(r.input_frames.load(Ordering::Relaxed), 480);
            let mut samples = [0.; 2];
            assert_eq!(r.consumer.pop_slice(&mut samples), 2);
            assert_eq!(samples[0], 2.);
            assert!((samples[1] - 1. / 3.).abs() < 0.001);
        }
        ctl.publish(&[]);
        assert!(!ctl.gate.live());
        tap.push(&dry, 2, &meters);
        assert!(left.consumer.is_empty());
        assert_eq!(tap.processor.resets, 1);
    }

    #[test]
    fn inline_limiter_does_not_carry_attenuation_into_a_new_session() {
        let (mut ctl, mut tap, mut dst) = setup();
        let meters = meter();
        ctl.publish(&[1]);
        tap.push(&[4.; 8], 2, &meters);
        assert_eq!(dst.consumer.try_pop(), Some(1.));
        assert_eq!(dst.consumer.try_pop(), Some(1.));
        ctl.publish(&[]);
        tap.push(&[0.; 4], 2, &meters);
        ctl.publish(&[1]);
        tap.push(&[0.5; 8], 2, &meters);
        assert_eq!(dst.consumer.try_pop(), Some(0.5));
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
    fn live_reindex_keeps_selected_inline_and_restores_its_standby_on_removal() {
        let (mut dry, normal) = stream(64);
        let (mut wet, selected) = stream(64);
        let (_, other) = stream(64);
        dry.producer.push_slice(&[0.25, 0.5]);
        wet.producer.push_slice(&[1., 2.]);
        let mut output = OutputState {
            fx: None,
            alternates: vec![Alternate {
                index: 0,
                other: normal,
                gate: Arc::new(Gate::new(15, 48000)),
                inline: true,
                standby_len: 2,
                idle_frames: 0,
            }],
            consumers: vec![selected],
            routes: vec![],
            channels: 1,
            meters: meter(),
            limiter: None,
            buffer_frames: 15,
        };
        let mut retained = Retained::default();
        retained.previous_returns.insert(3);
        retained.returns.insert(6, 3);
        let (_, mut edit) = retained.alternates(&[3], &[5, 6], &mut HashMap::new());
        edit(&mut output);
        Rewire::new(1, [Ok(other), Err(0)]).apply(&mut output.consumers);
        assert!(output.alternates[0].inline);
        assert_eq!(output.alternates[0].index, 1);
        assert_eq!(output.consumers[1].consumer.try_pop(), Some(1.));
        let mut removed = Retained::default();
        removed.previous_returns.insert(6);
        let (_, mut detach) = removed.alternates(&[5, 6], &[6], &mut HashMap::new());
        detach(&mut output);
        Rewire::new(2, [Err(1)]).apply(&mut output.consumers);
        assert!(output.alternates.is_empty());
        assert_eq!(output.consumers[0].consumer.try_pop(), Some(0.25));
    }

    #[test]
    fn terminal_mix_replaces_only_koe_and_keeps_application_audio() {
        let (mut ctl, mut tap, headphones) = setup();
        let (mix, wet) = stream(128);
        tap.outputs.push(mix);
        let (mut app, player) = stream(128);
        let (mut shared, standby) = stream(128);
        let route = || RouteMixMeta {
            leased: Default::default(),
            from_channels: vec![1],
            to_channels: vec![1],
            gain: 1.,
        };
        let mut output = OutputState {
            fx: None,
            alternates: vec![Alternate {
                index: 1,
                other: wet,
                gate: ctl.gate.clone(),
                inline: false,
                standby_len: 0,
                idle_frames: 0,
            }],
            consumers: vec![player, standby],
            routes: vec![route(), route()],
            channels: 1,
            meters: meter(),
            limiter: Some(PeakLimiter::new(48_000)),
            buffer_frames: 15,
        };
        app.producer.push_slice(&[2.; 15]);
        output.process(&mut [0.; 15]);
        ctl.publish(&[2]);
        tap.period(15);
        app.producer.push_slice(&[0.125; 30]);
        shared.producer.push_slice(&[0.75; 30]);
        tap.push(&[0.25; 34], 2, &meter());
        let mut block = [0.; 15];
        output.process(&mut block);
        assert_eq!(headphones.consumer.occupied_len(), 15);
        assert_eq!(block[14], (0.5 + 0.125) * 0.5);
        ctl.publish(&[]);
        output.process(&mut block);
        assert_eq!(block[14], (0.75 + 0.125) * 0.5);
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
