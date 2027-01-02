//! Audio engine: stream startup/shutdown, ring buffers, real-time mixing.
//!
//! Uses one SPSC ring buffer per route (SPEC.md §8.3, option 1) to support
//! fan-out (one input feeding multiple outputs). The input callback for device
//! `D` writes its full physical interleaved frames into every route buffer
//! where `D` is `from`. The output callback for device `O` reads from every
//! route buffer where `O` is `to`.
//!
//! Live changes preserve device callbacks and move unchanged SPSC endpoints
//! into preallocated routing tables at the next block boundary.

#[path = "live_graph.rs"]
mod live_graph;
use crate::devices::ResolvedAudioDevices;
use live_graph::{Callback, Changes, Live, Rewire};
use std::collections::HashMap;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, InputCallbackInfo, OutputCallbackInfo, SampleFormat, StreamConfig};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};

#[cfg(target_os = "macos")]
#[path = "mic_writer.rs"]
mod mic_writer;

enum Stream {
    Cpal(cpal::Stream),
    #[cfg(target_os = "macos")]
    Writer(mic_writer::Writer),
}
impl Stream {
    fn play(&self) -> Result<(), cpal::Error> {
        match self {
            Self::Cpal(s) => s.play(),
            #[cfg(target_os = "macos")]
            Self::Writer(s) => s.play(),
        }
    }
    fn buffer_size(&self) -> Result<u32, cpal::Error> {
        match self {
            Self::Cpal(s) => s.buffer_size(),
            #[cfg(target_os = "macos")]
            Self::Writer(s) => s.buffer_size(),
        }
    }
}

use crate::error::AppError;
use crate::meter::MeterBank;
use crate::mixer::{PeakLimiter, render_route};
use crate::validate::ValidatedConfig;

#[cfg(target_os = "macos")]
#[path = "inline_monitor.rs"]
pub(crate) mod inline_monitor;

// ─── AudioEngine ───────────────────────────────────────────────────────────

/// The audio engine owns all streams and ring buffers for a single plan.
///
/// When the config file changes, call [`AudioEngine::apply_plan`] to swap in a
/// new plan without restarting the process.
pub struct AudioEngine {
    plan: ValidatedConfig,
    resolved: crate::devices::ResolvedAudioDevices,
    pub(crate) lease_endpoint: crate::provider::RouteControls,
    committed_lease: crate::provider::RouteControls,
    #[cfg(target_os = "macos")]
    monitors: Vec<crate::direct_monitor::Monitor>,
    #[cfg(target_os = "macos")]
    inline: Vec<inline_monitor::Control>,
    // Cost of the last committed edit per input, including edits still
    // queued for the callback. HAL may report a different period after open.
    bank_costs: HashMap<String, (crate::composite::Cost, Arc<AtomicBool>)>,
    output_costs: HashMap<String, (crate::composite::Cost, Arc<AtomicBool>)>,
    input_streams: HashMap<String, Live<InputState>>,
    output_streams: HashMap<String, Live<OutputState>>,
    meter_bank: Arc<MeterBank>,
    running: Arc<AtomicBool>,
    fatal_error: Arc<AtomicBool>,
}

/// Result of an engine state query — used by the TUI main loop.
pub enum EngineState {
    /// Engine is running normally.
    Running,
    /// A fatal audio error occurred.
    FatalError,
    /// Ctrl-C was received.
    Stopped,
}

struct OpenFailure {
    error: AppError,
    // Alias, direction and (if available) the period reported by the backend.
    retry: Option<(String, bool, Option<u32>)>,
}

impl From<AppError> for OpenFailure {
    fn from(error: AppError) -> Self {
        Self { error, retry: None }
    }
}

impl OpenFailure {
    fn stream(alias: &str, input: bool, frames: u32, err: cpal::Error) -> Self {
        let side = if input { "input" } else { "output" };
        let retry = matches!(
            err.kind(),
            cpal::ErrorKind::UnsupportedConfig | cpal::ErrorKind::InvalidInput
        )
        .then(|| (alias.to_owned(), input, None));
        Self {
            error: AppError::runtime(format!(
                "failed to open {side} stream for {alias} with {frames} frames: {err}"
            )),
            retry,
        }
    }
}

pub use crate::devices::resolve_devices as resolve_plan;

impl AudioEngine {
    /// Create a new engine and open all streams immediately.
    ///
    /// # Errors
    ///
    /// Returns `AppError` (Runtime) on fatal audio/stream errors.
    pub fn new(
        plan: ValidatedConfig,
        resolved: crate::devices::ResolvedAudioDevices,
        lease_endpoint: crate::provider::RouteControls,
    ) -> Result<Self, crate::error::AppError> {
        let meter_bank = Arc::new(MeterBank::for_plan(&plan, &resolved));
        let running = Arc::new(AtomicBool::new(true));
        let fatal_error = Arc::new(AtomicBool::new(false));

        let mut engine = Self {
            plan,
            resolved,
            committed_lease: lease_endpoint.clone(),
            lease_endpoint,
            #[cfg(target_os = "macos")]
            monitors: Vec::new(),
            #[cfg(target_os = "macos")]
            inline: Vec::new(),
            bank_costs: HashMap::new(),
            output_costs: HashMap::new(),
            input_streams: HashMap::new(),
            output_streams: HashMap::new(),
            meter_bank,
            running,
            fatal_error,
        };

        engine.replace_streams(engine.plan.clone(), engine.resolved.clone())?;
        Ok(engine)
    }

    /// Shared handle to the meter bank (for TUI reads).
    pub fn meter_bank(&self) -> &Arc<MeterBank> {
        &self.meter_bank
    }

    pub(crate) fn buffer_label(&self) -> String {
        self.resolved.buffer_label()
    }

    pub fn edits_applied(&self) -> bool {
        self.input_streams.values().all(Live::applied)
            && self.output_streams.values().all(Live::applied)
    }

    pub fn flow_stream_count(&self) -> Option<usize> {
        (!self.plan.routes.is_empty()
            && self.plan.routes.iter().enumerate().all(|(i, r)| {
                !r.mute
                    && self.resolved.route_enabled(i)
                    && self.input_streams.contains_key(&r.from)
                    && self.output_streams.contains_key(&r.to)
            }))
        .then_some(self.input_streams.len() + self.output_streams.len())
    }

    pub fn sending_to(&self, endpoint: &str) -> bool {
        self.plan.routes.iter().enumerate().any(|(i, r)| {
            !r.mute
                && self.resolved.route_enabled(i)
                && self.output_streams.contains_key(&r.to)
                && self
                    .plan
                    .device_by_name(&r.to)
                    .is_some_and(|d| d.device.strip_prefix("id:") == Some(endpoint))
        })
    }

    /// Signal the engine to stop.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Check the current engine state.
    pub fn state(&self) -> EngineState {
        if self.fatal_error.load(Ordering::SeqCst) {
            EngineState::FatalError
        } else if self.running.load(Ordering::SeqCst) {
            EngineState::Running
        } else {
            EngineState::Stopped
        }
    }

    pub fn runtime_snapshot(&self) -> crate::RuntimeSnapshot {
        use crate::RuntimeState;
        let state = match self.state() {
            EngineState::Running => RuntimeState::Running,
            EngineState::FatalError => RuntimeState::FatalError,
            EngineState::Stopped => RuntimeState::Stopped,
        };
        let mut disabled: Vec<usize> = self
            .resolved
            .disabled_route_indices
            .iter()
            .copied()
            .collect();
        disabled.sort_unstable();
        let mut unavailable_inputs: Vec<String> =
            self.resolved.unavailable_inputs.iter().cloned().collect();
        unavailable_inputs.sort();
        let mut unavailable_outputs: Vec<String> =
            self.resolved.unavailable_outputs.iter().cloned().collect();
        unavailable_outputs.sort();
        let mut warnings = self.plan.warnings.clone();
        for (alias, (_, failed)) in &self.bank_costs {
            if failed.load(Ordering::Acquire) {
                warnings.push(format!("input {alias}: FX failed, affected routes muted"));
            }
        }
        for (alias, (_, failed)) in &self.output_costs {
            if failed.load(Ordering::Acquire) {
                warnings.push(format!("output {alias}: FX failed, muted"));
            }
        }
        warnings.extend(self.resolved.connect_warnings.iter().cloned());
        #[cfg(target_os = "macos")]
        warnings.extend(
            self.inline
                .iter()
                .filter_map(inline_monitor::Control::warning),
        );
        crate::RuntimeSnapshot {
            state,
            disabled_route_indices: disabled,
            unavailable_inputs,
            unavailable_outputs,
            warnings,
        }
    }

    /// Resolve and stage a plan before publishing any edits to running streams.
    pub fn apply_plan(
        &mut self,
        plan: ValidatedConfig,
        lease_endpoint: crate::provider::RouteControls,
    ) -> Result<(), AppError> {
        // Gain/mute edits never require device enumeration. Device changes and
        // invalidation take the explicit refresh path.
        let same_layout = self.plan.config.engine == plan.config.engine
            && self.plan.devices.len() == plan.devices.len()
            && self.plan.devices.iter().zip(&plan.devices).all(|(a, b)| {
                a.name == b.name
                    && a.device == b.device
                    && a.required_input_channels == b.required_input_channels
                    && a.required_output_channels == b.required_output_channels
            })
            && self.plan.routes.len() == plan.routes.len()
            && self.plan.routes.iter().zip(&plan.routes).all(|(a, b)| {
                a.from == b.from
                    && a.to == b.to
                    && a.from_channels == b.from_channels
                    && a.to_channels == b.to_channels
            });
        let resolved = if same_layout {
            self.resolved.clone()
        } else {
            resolve_plan(&plan)?
        };
        let previous = std::mem::replace(&mut self.lease_endpoint, lease_endpoint);
        let result = self.replace_streams(plan, resolved);
        if result.is_err() {
            self.lease_endpoint = previous;
        } else {
            self.committed_lease.clone_from(&self.lease_endpoint);
        }
        result
    }

    fn fx_failed(&self) -> bool {
        self.output_costs
            .values()
            .chain(self.bank_costs.values())
            .any(|(_, failed)| failed.load(Ordering::Acquire))
    }

    // Run on the slow control tick. Reuse live devices without triggering
    // inventory invalidation (which would tear down unrelated streams).
    pub fn retry_failed_fx(&mut self) {
        if self.fx_failed()
            && !crate::daemon::blocked()
            && let Err(error) = self.replace_streams(self.plan.clone(), self.resolved.clone())
        {
            tracing::warn!(%error, "FX recovery failed");
        }
    }

    pub fn collect_retired(&mut self) {
        for stream in self.input_streams.values_mut() {
            stream.collect();
        }
        for stream in self.output_streams.values_mut() {
            stream.collect();
        }
    }

    fn replace_streams(
        &mut self,
        plan: ValidatedConfig,
        mut resolved: ResolvedAudioDevices,
    ) -> Result<(), AppError> {
        let same_engine = self.plan.config.engine == plan.config.engine;
        let mut keep_inputs = HashMap::new();
        let mut keep_outputs = HashMap::new();
        let mut periods = HashMap::new();
        if same_engine {
            for (alias, dev) in &resolved.devices {
                let Some(old) = self.resolved.devices.get(alias) else {
                    continue;
                };
                for (streams, live, device, old_device, settings, old_settings) in [
                    (
                        &mut keep_inputs,
                        self.input_streams
                            .get(alias)
                            .map(|s| (&s.invalid, &s.routes)),
                        &dev.input,
                        &old.input,
                        &dev.input_config,
                        &old.input_config,
                    ),
                    (
                        &mut keep_outputs,
                        self.output_streams
                            .get(alias)
                            .map(|s| (&s.invalid, &s.routes)),
                        &dev.output,
                        &old.output,
                        &dev.output_config,
                        &old.output_config,
                    ),
                ] {
                    if let (Some((invalid, routes)), Some(d), Some(o), Some(s), Some(prev)) =
                        (live, device, old_device, settings, old_settings)
                        && !invalid.load(Ordering::Acquire)
                        && s.config == prev.config
                        && let Ok(id) = d.id()
                        && o.id().ok().as_ref() == Some(&id)
                    {
                        periods.insert(id, prev.frames);
                        streams.insert(alias.clone(), routes.clone());
                    }
                }
            }
        }
        if same_engine
            && self.lease_endpoint == self.committed_lease
            && self.plan.routes == plan.routes
            && self.plan.config.output_fx == plan.config.output_fx
            && !self.fx_failed()
            && self.resolved.same_streams(&resolved)
            && self.plan.devices.iter().all(|d| {
                plan.device_by_name(&d.name)
                    .is_some_and(|new| new.limiter == d.limiter)
            })
            && self.input_streams.len() == keep_inputs.len()
            && self.output_streams.len() == keep_outputs.len()
            && (!self.input_streams.is_empty() || self.resolved.active_route_count(&self.plan) == 0)
        {
            self.plan = plan;
            self.resolved.connect_warnings = resolved.connect_warnings;
            self.resolved.unavailable_inputs = resolved.unavailable_inputs;
            self.resolved.unavailable_outputs = resolved.unavailable_outputs;
            return Ok(());
        }

        // A newly connected endpoint can change the negotiation group. Never
        // resize a running device, including when opening its other direction.
        loop {
            for dev in resolved.devices.values_mut() {
                for (device, settings) in [
                    (&dev.input, &mut dev.input_config),
                    (&dev.output, &mut dev.output_config),
                ] {
                    if let (Some(d), Some(s)) = (device, settings)
                        && let Ok(id) = d.id()
                        && let Some(&frames) = periods.get(&id)
                    {
                        s.frames = frames;
                    }
                }
            }
            let Err(failure) =
                self.try_open_streams(&plan, &mut resolved, &keep_inputs, &keep_outputs)
            else {
                self.plan = plan;
                self.resolved = resolved;
                return Ok(());
            };
            let Some((alias, input, reported)) = failure.retry else {
                return Err(failure.error);
            };
            let dev = &resolved.devices[&alias];
            let handle = if input { &dev.input } else { &dev.output };
            if handle
                .as_ref()
                .and_then(|d| d.id().ok())
                .is_some_and(|id| periods.contains_key(&id))
                || !resolved.retry_period(&plan, &alias, input, reported)
            {
                return Err(failure.error);
            }
            tracing::debug!(%alias,reason=%failure.error,"retrying with a larger audio buffer");
        }
    }

    /// Re-scan audio devices while running and rebuild streams if device
    /// connectivity changed. Returns connection/disconnection log messages.
    ///
    /// Unlike startup, this does not surface missing-device warnings. A device
    /// disappearing or reappearing during normal operation is represented only
    /// as a connectivity event in the TUI log.
    pub fn refresh_devices(
        &mut self,
        invalidated: bool,
    ) -> Result<Vec<String>, crate::error::AppError> {
        let new_resolved = resolve_plan(&self.plan)?;
        let events = self.resolved.connectivity_events(&new_resolved, &self.plan);
        if !invalidated && !self.fx_failed() && self.resolved.same_streams(&new_resolved) {
            self.resolved.unavailable_inputs = new_resolved.unavailable_inputs;
            self.resolved.unavailable_outputs = new_resolved.unavailable_outputs;
            self.resolved.connect_warnings = new_resolved.connect_warnings;
            return Ok(events);
        }

        self.replace_streams(self.plan.clone(), new_resolved)?;

        Ok(events)
    }

    #[cfg(target_os = "macos")]
    pub fn refresh_inline(&mut self) {
        let mut active = false;
        for control in &mut self.inline {
            active |= control.refresh();
        }
        self.meter_bank.inline.store(active, Ordering::Relaxed);
    }

    #[cfg(target_os = "macos")]
    pub fn poll_monitors(&mut self) {
        for control in &self.inline {
            control.report();
        }
        let mut direct = false;
        for monitor in &mut self.monitors {
            direct |= monitor.poll();
        }
        self.meter_bank.direct.store(direct, Ordering::Relaxed);
    }

    /// Tear down all streams.
    fn teardown_streams(&mut self) {
        // Drop output first, then input, to minimise clicks.
        #[cfg(target_os = "macos")]
        self.monitors.clear();
        #[cfg(target_os = "macos")]
        self.inline.clear();
        self.meter_bank.inline.store(false, Ordering::Relaxed);
        self.meter_bank.direct.store(false, Ordering::Relaxed);
        self.output_streams.clear();
        self.input_streams.clear();
        self.bank_costs.clear();
        self.output_costs.clear();
    }

    fn try_open_streams(
        &mut self,
        plan: &ValidatedConfig,
        resolved: &mut ResolvedAudioDevices,
        keep_inputs: &HashMap<String, Vec<usize>>,
        keep_outputs: &HashMap<String, Vec<usize>>,
    ) -> Result<(), OpenFailure> {
        let mut meters = MeterBank::for_plan(plan, resolved);
        meters.inherit(&self.meter_bank);
        let mut preserve = std::collections::HashSet::new();
        for (alias, dev) in &resolved.devices {
            if let Some(prev) = self.resolved.devices.get(alias)
                && (keep_inputs.contains_key(alias)
                    || (dev.input_config.is_none() && !self.input_streams.contains_key(alias)))
                && (keep_outputs.contains_key(alias)
                    || (dev.output_config.is_none() && !self.output_streams.contains_key(alias)))
                && prev.preferred_input_channels == dev.preferred_input_channels
                && prev.preferred_output_channels == dev.preferred_output_channels
                && meters.preserve_alias(&self.meter_bank, alias)
            {
                preserve.insert(alias.clone());
            }
        }
        let signals = Arc::new(meters.signals());
        let meters = Arc::new(meters);
        let requested = plan.config.engine.buffer_size;
        let mut inputs = Changes::new();
        let mut outputs = Changes::new();
        let mut remaining_samples = AUDIO_SAMPLE_BUDGET;
        let mut voices = 4;
        let mut input_indices: HashMap<String, Vec<usize>> = HashMap::new();
        let mut bindings = HashMap::new();
        let mut previous = HashMap::new();
        let mut claimed = vec![false; self.plan.routes.len()];
        let mut producers = HashMap::new();
        let mut consumers = HashMap::new();

        for (i, route) in plan.routes.iter().enumerate() {
            if !resolved.route_enabled(i) {
                continue;
            }
            let input = resolved.devices[&route.from].input_config.as_ref().unwrap();
            let output = resolved.devices[&route.to].output_config.as_ref().unwrap();
            let channels = usize::from(input.config.channels());
            if let Some(instance) = route.composite.as_deref() {
                if channels == 0
                    || input.config.sample_rate() != audiorouter_core::composite::RATE
                    || output.config.sample_rate() != audiorouter_core::composite::RATE
                    || route.from_channels.is_empty()
                    || route.from_channels.iter().any(|&channel| channel != 1)
                {
                    return Err(AppError::config(format!(
                        "route {i}: composite requires 48 kHz and input channel 1"
                    ))
                    .into());
                }
                if let Some(old) = bindings.insert(&instance.id, (&route.from, instance))
                    && old != (&route.from, instance)
                {
                    return Err(AppError::config(format!(
                        "route {i}: inconsistent composite input or definition"
                    ))
                    .into());
                }
            }
            input_indices.entry(route.from.clone()).or_default().push(i);
            let period = requested.max(input.frames).max(output.frames);
            let capacity = route_capacity(
                period as usize,
                channels,
                usize::from(output.config.channels()),
                &mut remaining_samples,
            )?;
            // Match occurrences individually. Duplicate parallel routes must
            // never claim the same SPSC endpoint.
            // A lease boundary invalidates the affected queue and metadata,
            // even if aliases, format and gains are all unchanged.
            let lease_boundary = self.lease_endpoint != self.committed_lease
                && [&route.from, &route.to].iter().any(|alias| {
                    plan.device_by_name(alias).is_some_and(|d| {
                        self.lease_endpoint.get(&d.device) != self.committed_lease.get(&d.device)
                    })
                });
            let failed_input = route.composite.is_some()
                && self
                    .bank_costs
                    .get(&route.from)
                    .is_some_and(|(_, failed)| failed.load(Ordering::Acquire));
            if !lease_boundary
                && !failed_input
                && let (Some(src), Some(dst)) =
                    (keep_inputs.get(&route.from), keep_outputs.get(&route.to))
                && let Some((old, a, b)) =
                    claim_route(&self.plan.routes, route, src, dst, &mut claimed)
            {
                previous.insert(i, old);
                producers.insert(i, Err(a));
                consumers.insert(i, Err(b));
                continue;
            }
            let digital_loopback = [&route.from, &route.to].iter().all(|alias| {
                let name = &resolved.devices[*alias].name;
                plan.config.virtual_devices.iter().any(|d| &d.name == name)
            });
            let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
            #[cfg(feature = "route-profile")]
            let input_frames = route_profile::register(i, &route.from, &route.to, false, capacity);
            #[cfg(not(feature = "route-profile"))]
            let input_frames = Arc::new(RoutePeriod::default());
            producers.insert(
                i,
                Ok(RouteProducer {
                    lost: 0,
                    producer,
                    input_frames: input_frames.clone(),
                }),
            );
            consumers.insert(
                i,
                Ok(ConsumerEntry {
                    consumer,
                    channels,
                    input_frames,
                    surplus_blocks: 0,
                    jitter_hold: 0,
                    zero: (cfg!(target_os = "macos")
                        && !digital_loopback
                        && resolved.devices[&route.from]
                            .input
                            .as_ref()
                            .and_then(|v| v.id().ok())
                            .is_some_and(|id| {
                                crate::distribution::selection_owner(id.id())
                                    == Some(crate::distribution::SELECTION_ID)
                            })
                        && resolved.devices[&route.to]
                            .output
                            .as_ref()
                            .and_then(|v| v.id().ok())
                            .is_some_and(|id| crate::devices::mix_token(id.id()).is_some()))
                    .then(|| meters.zero_run()),
                    fade_in: false,
                    digital_loopback,
                    priming: digital_loopback && period <= 32,
                }),
            );
        }
        // Reserve mandatory DSP ahead of optional monitor paths. Match the
        // actual retained SPSC occurrences in callback order, not global
        // route indices. A lease change or a replaced endpoint breaks reuse.
        let mut bank_costs = HashMap::new();
        let mut prepared_banks = HashMap::new();
        for (alias, indices) in &input_indices {
            if !indices.iter().any(|&i| plan.routes[i].composite.is_some()) {
                continue;
            }
            let config_error =
                |err: anyhow::Error| AppError::config(format!("input {alias}: {err}"));
            let cost = if let Some(old) = keep_inputs.get(alias)
                && same_stream_slots(old, indices, &previous)
                && let Some((cost, failed)) = self.bank_costs.get(alias)
                && !failed.load(Ordering::Acquire)
            {
                cost.reserve(&mut remaining_samples, &mut voices)
                    .map_err(config_error)?;
                (*cost, failed.clone())
            } else {
                let settings = resolved.devices[alias].input_config.as_ref().unwrap();
                let before = (remaining_samples, voices);
                let bank = crate::composite::Bank::prepare(
                    indices.iter().map(|&i| plan.routes[i].composite.as_deref()),
                    settings.frames as usize,
                    settings.config.channels() as usize,
                    &mut remaining_samples,
                    &mut voices,
                )
                .map_err(config_error)?
                .ok_or_else(|| AppError::config("missing composite processor"))?;
                let failed = bank.failed.clone();
                prepared_banks.insert(alias.clone(), bank);
                (
                    crate::composite::Cost::used(before, (remaining_samples, voices)),
                    failed,
                )
            };
            bank_costs.insert(alias.clone(), cost);
        }
        let mut output_costs = HashMap::new();
        let mut prepared_outputs = HashMap::new();
        for (alias, instance) in &plan.config.output_fx {
            let indices: Vec<_> = plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| resolved.route_enabled(*i) && &r.to == alias)
                .map(|(i, _)| i)
                .collect();
            if indices.is_empty() {
                continue;
            }
            let settings = resolved.devices[alias].output_config.as_ref().unwrap();
            if settings.config.sample_rate() != audiorouter_core::composite::RATE {
                return Err(AppError::config(format!("output {alias}: FX requires 48 kHz")).into());
            }
            let config_error =
                |err: anyhow::Error| AppError::config(format!("output {alias}: {err}"));
            // A replaced source or lease must not inherit delayed audio.
            if let Some(old) = keep_outputs.get(alias)
                && same_stream_slots(old, &indices, &previous)
                && self.plan.config.output_fx.get(alias) == Some(instance)
                && let Some((cost, failed)) = self.output_costs.get(alias)
                && !failed.load(Ordering::Acquire)
            {
                cost.reserve(&mut remaining_samples, &mut voices)
                    .map_err(config_error)?;
                output_costs.insert(alias.clone(), (*cost, failed.clone()));
            } else {
                let before = (remaining_samples, voices);
                let fx = crate::composite::OutputFx::prepare(
                    instance,
                    settings.frames as usize,
                    settings.config.channels() as usize,
                    &mut remaining_samples,
                    &mut voices,
                )
                .map_err(config_error)?;
                let cost = crate::composite::Cost::used(before, (remaining_samples, voices));
                output_costs.insert(alias.clone(), (cost, fx.failed.clone()));
                prepared_outputs.insert(alias.clone(), fx);
            }
        }
        #[cfg(target_os = "macos")]
        let monitors = {
            let mut monitors = crate::direct_monitor::prepare(plan, resolved, &self.lease_endpoint);
            // Inline recreates a bridge's premix in the source callback. Only
            // its normal HAL return carries the bridge's output FX history.
            for alias in output_costs.keys() {
                if let Some(monitor) = monitors.get_mut(alias)
                    && monitor.inline
                    && !inline_monitor::supports_premix(&plan.config.output_fx[alias])
                {
                    resolved.connect_warnings.push(format!(
                        "output {alias}: output FX requires the HAL return; Inline disabled for this bridge"
                    ));
                    monitor.inline = false;
                }
            }
            // Retained inline returns must obey the same eligibility as
            // newly discovered ones. An alternate must never bypass DSP.
            for (i, r) in plan.routes.iter().enumerate() {
                if resolved.route_enabled(i) && r.composite.is_some() {
                    for endpoint in [&r.from, &r.to] {
                        if let Some(monitor) = monitors.get_mut(endpoint) {
                            monitor.inline = false;
                        }
                    }
                }
            }
            monitors
        };
        #[cfg(target_os = "macos")]
        let retained = inline_monitor::Retained::prepare(
            &monitors,
            self,
            plan,
            resolved,
            &previous,
            &mut remaining_samples,
        )?;
        #[cfg(target_os = "macos")]
        let mut inline = inline_monitor::Plan::discover(
            &monitors,
            &self.lease_endpoint,
            plan,
            resolved,
            &mut remaining_samples,
            &retained,
        );

        for (alias, dev) in &resolved.devices {
            let Some(indices) = input_indices.remove(alias) else {
                continue;
            };
            let settings = dev.input_config.as_ref().unwrap();
            let channels = settings.config.channels() as usize;
            let old = keep_inputs.get(alias);
            let mut routes = Rewire::new(
                old.map_or(0, Vec::len),
                indices.iter().map(|i| producers.remove(i).unwrap()),
            );
            #[cfg(target_os = "macos")]
            let mut taps = retained.taps(alias, inline.taps.remove(alias).unwrap_or_default());
            #[cfg(not(target_os = "macos"))]
            let same_inline = true;
            #[cfg(target_os = "macos")]
            let same_inline = taps.unchanged;
            let mut bank = prepared_banks.remove(alias);
            let requires_bank = bank_costs.contains_key(alias);
            let retain_bank = requires_bank && bank.is_none();
            let same_bank = retain_bank || (!requires_bank && !self.bank_costs.contains_key(alias));
            if old.is_some()
                && preserve.contains(alias)
                && routes.unchanged
                && same_inline
                && same_bank
            {
                inputs.unchanged.insert(alias.clone(), indices);
                continue;
            }
            let mut writers = (!preserve.contains(alias)).then(|| {
                StreamMeters::new(
                    &meters,
                    alias,
                    channels,
                    dev.preferred_input_channels as usize,
                    true,
                )
            });
            let mut edit = move |state: &mut InputState| {
                routes.apply(&mut state.producers);
                if !retain_bank {
                    std::mem::swap(&mut bank, &mut state.bank);
                }
                state.requires_bank = requires_bank;
                #[cfg(target_os = "macos")]
                taps.apply(&mut state.taps);
                if let Some(w) = writers.as_mut() {
                    std::mem::swap(w, &mut state.meters);
                }
            };
            if old.is_some() {
                inputs
                    .edits
                    .insert(alias.clone(), (indices, Box::new(edit)));
            } else {
                let mut state = InputState {
                    requires_bank: false,
                    bank: None,
                    #[cfg(target_os = "macos")]
                    taps: vec![],
                    producers: vec![],
                    channels,
                    meters: StreamMeters::silent(&meters, channels),
                };
                edit(&mut state);
                let stream = Live::open(state, indices, |callback, invalid| {
                    build_input_stream(
                        dev.input.as_ref().unwrap(),
                        settings.stream_config(),
                        settings.config.sample_format(),
                        callback,
                        invalid,
                        signals.clone(),
                        settings.frames as usize,
                    )
                    .map(Stream::Cpal)
                })
                .map_err(|e| OpenFailure::stream(alias, true, settings.frames, e))?;
                inputs.opened.insert(alias.clone(), stream);
            }
        }
        for (alias, dev) in &resolved.devices {
            let indices: Vec<_> = plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| resolved.route_enabled(*i) && &r.to == alias)
                .map(|(i, _)| i)
                .collect();
            if indices.is_empty() {
                continue;
            }
            let settings = dev.output_config.as_ref().unwrap();
            let channels = settings.config.channels() as usize;
            let old = keep_outputs.get(alias);
            let mut routes = Rewire::new(
                old.map_or(0, Vec::len),
                indices.iter().map(|i| consumers.remove(i).unwrap()),
            );
            let mut meta = indices
                .iter()
                .map(|&i| {
                    let route = &plan.routes[i];
                    RouteMixMeta::guarded(route, plan, &self.lease_endpoint)
                })
                .collect();
            let mut fx = prepared_outputs.remove(alias);
            let replace_fx = fx.is_some()
                || (self.output_costs.contains_key(alias) && !output_costs.contains_key(alias));
            let limiter = plan.device_by_name(alias).is_some_and(|d| d.limiter);
            #[cfg(target_os = "macos")]
            let (same_inline, mut alternates) = retained.alternates(
                old.map_or(&[], Vec::as_slice),
                &indices,
                &mut inline.returns,
            );
            #[cfg(not(target_os = "macos"))]
            let same_inline = true;
            if old.is_some()
                && preserve.contains(alias)
                && routes.unchanged
                && same_inline
                && !replace_fx
                && self
                    .plan
                    .device_by_name(alias)
                    .is_some_and(|d| d.limiter == limiter)
            {
                outputs.unchanged.insert(alias.clone(), indices);
                continue;
            }
            let mut writers = (!preserve.contains(alias)).then(|| {
                StreamMeters::new(
                    &meters,
                    alias,
                    channels,
                    dev.preferred_output_channels as usize,
                    false,
                )
            });
            // Build a fresh envelope only when opening or enabling the output.
            let was_enabled =
                old.is_some() && self.plan.device_by_name(alias).is_some_and(|d| d.limiter);
            let mut fresh =
                (limiter && !was_enabled).then(|| PeakLimiter::new(settings.config.sample_rate()));
            let mut edit = move |state: &mut OutputState| {
                #[cfg(target_os = "macos")]
                alternates(state);
                routes.apply(&mut state.consumers);
                std::mem::swap(&mut meta, &mut state.routes);
                if let Some(w) = writers.as_mut() {
                    std::mem::swap(w, &mut state.meters);
                }
                if replace_fx {
                    std::mem::swap(&mut fx, &mut state.fx);
                }
                state.update_limiter(limiter, &mut fresh);
            };
            if old.is_some() {
                outputs
                    .edits
                    .insert(alias.clone(), (indices, Box::new(edit)));
            } else {
                let mut state = OutputState {
                    #[cfg(target_os = "macos")]
                    alternates: vec![],
                    consumers: vec![],
                    routes: vec![],
                    channels,
                    fx: None,
                    limiter: None,
                    buffer_frames: settings.frames as usize,
                    meters: StreamMeters::silent(&meters, channels),
                };
                edit(&mut state);
                let stream = Live::open(state, indices, |callback, invalid| {
                    #[cfg(target_os = "macos")]
                    if let Some(device) = dev.output.as_ref()
                        && crate::devices::is_virtual_mic(device)
                    {
                        return mic_writer::Writer::new(
                            device.id()?.id(),
                            settings.config.channels(),
                            settings.frames,
                            callback,
                            invalid,
                        )
                        .map(Stream::Writer);
                    }
                    build_output_stream(
                        dev.output.as_ref().unwrap(),
                        settings.stream_config(),
                        settings.config.sample_format(),
                        callback,
                        invalid,
                        signals.clone(),
                        settings.frames as usize,
                    )
                    .map(Stream::Cpal)
                })
                .map_err(|e| OpenFailure::stream(alias, false, settings.frames, e))?;
                outputs.opened.insert(alias.clone(), stream);
            }
        }
        let opened = |input: bool| -> Vec<(&str, &Stream, u32)> {
            if input {
                inputs
                    .opened
                    .iter()
                    .map(|(a, s)| {
                        (
                            a.as_str(),
                            &s.stream,
                            resolved.devices[a].input_config.as_ref().unwrap().frames,
                        )
                    })
                    .collect()
            } else {
                outputs
                    .opened
                    .iter()
                    .map(|(a, s)| {
                        (
                            a.as_str(),
                            &s.stream,
                            resolved.devices[a].output_config.as_ref().unwrap().frames,
                        )
                    })
                    .collect()
            }
        };
        let new_inputs = opened(true);
        let new_outputs = opened(false);
        for alias in inputs.edits.keys() {
            if !self.input_streams.get_mut(alias).unwrap().collect() {
                return Err(AppError::runtime(format!(
                    "{alias}: input has not consumed previous routing change"
                ))
                .into());
            }
        }
        for alias in outputs.edits.keys() {
            if !self.output_streams.get_mut(alias).unwrap().collect() {
                return Err(AppError::runtime(format!(
                    "{alias}: output has not consumed previous routing change"
                ))
                .into());
            }
        }
        // CoreAudio applies frame sizes device-wide. Check after building both
        // directions, then start sinks before sources so setup time never queues audio.
        let mut actual_sizes = Vec::new();
        for (input, streams) in [(false, &new_outputs), (true, &new_inputs)] {
            for (alias, stream, buffer_frames) in streams {
                match stream.buffer_size() {
                    Ok(actual) => {
                        tracing::debug!(
                            alias,
                            buffer_frames,
                            actual,
                            "stream buffer size (frames)"
                        );
                        // Reserve at least two complete periods for jitter even if the
                        // backend rounds up the requested size.
                        if actual > (*buffer_frames).max(requested).saturating_mul(2) || actual == 0
                        {
                            return Err(OpenFailure {
                                error: AppError::runtime(format!(
                                    "{alias}: requested {buffer_frames} frames, device reports {actual} outside safe buffering limits. Set engine.buffer_size to the device period"
                                )),
                                retry: (actual > *buffer_frames)
                                    .then(|| (alias.to_string(), input, Some(actual))),
                            });
                        }
                        if actual != *buffer_frames {
                            actual_sizes.push((alias.to_string(), input, *buffer_frames, actual));
                        }
                    }
                    Err(e) => {
                        tracing::warn!(alias, buffer_frames, "cannot verify fixed buffer size: {e}")
                    }
                }
            }
        }
        for (direction, streams) in [("output", &new_outputs), ("input", &new_inputs)] {
            for (alias, stream, _) in streams {
                stream.play().map_err(|e| {
                    AppError::runtime(format!(
                        "failed to start {direction} stream for {alias}: {e}"
                    ))
                })?;
            }
        }
        outputs.commit(&mut self.output_streams);
        inputs.commit(&mut self.input_streams);
        self.bank_costs = bank_costs;
        self.output_costs = output_costs;
        self.meter_bank = meters;
        for (alias, input, requested, actual) in actual_sizes {
            let device = resolved.devices.get_mut(&alias).unwrap();
            let settings = if input {
                &mut device.input_config
            } else {
                &mut device.output_config
            };
            settings.as_mut().unwrap().frames = actual;
            let message = format!("{alias}: requested {requested} frames, device reports {actual}");
            tracing::warn!("{message}");
            resolved.connect_warnings.push(message);
        }
        #[cfg(target_os = "macos")]
        {
            resolved.connect_warnings.extend(inline.warnings);
            retained.commit(&mut self.inline, inline.controls);
            crate::direct_monitor::Monitor::reconcile(&mut self.monitors, &monitors);
        }
        Ok(())
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.teardown_streams();
    }
}

// ─── Config watcher (moved to audiorouter-core::monitor) ───────────────────
// ConfigFileWatcher is now provided by audiorouter_core::ConfigFileWatcher.
// The TUI imports it directly from core.

/// Metadata for each route used by the output callback mixer.
struct RouteMixMeta {
    leased: [Option<crate::provider::RouteControl>; 2],
    from_channels: Vec<usize>,
    to_channels: Vec<usize>,
    gain: f32,
}

impl RouteMixMeta {
    fn guarded(
        route: &crate::validate::ValidatedRoute,
        plan: &ValidatedConfig,
        controls: &crate::provider::RouteControls,
    ) -> Self {
        let mut result = Self::from(route);
        result.leased = [&route.from, &route.to].map(|alias| {
            plan.device_by_name(alias)
                .and_then(|d| controls.get(&d.device))
                .cloned()
        });
        result
    }
    #[cfg(target_os = "macos")]
    #[inline]
    fn valid(&self) -> bool {
        self.leased
            .iter()
            .flatten()
            .all(|v| crate::provider::lease_valid(&v.clock))
    }
}
impl From<&crate::validate::ValidatedRoute> for RouteMixMeta {
    fn from(route: &crate::validate::ValidatedRoute) -> Self {
        Self {
            leased: Default::default(),
            from_channels: route.from_channels.clone(),
            to_channels: route.to_channels.clone(),
            gain: if route.mute {
                0.0
            } else {
                // Fuse zero-latency Gain devices into the existing channel mix.
                route
                    .nodes
                    .iter()
                    .map(|n| {
                        audiorouter_core::composite::linear_gain(n.gain_db.expect("validated Gain"))
                    })
                    .product()
            },
        }
    }
}

/// Consumer side of a per-route ring buffer.
struct ConsumerEntry {
    consumer: HeapCons<f32>,
    input_frames: Arc<RoutePeriod>,
    channels: usize,
    surplus_blocks: u16,
    jitter_hold: usize,
    zero: Option<crate::meter::ZeroRun>,
    fade_in: bool,
    digital_loopback: bool,
    priming: bool,
}

// Cap aggregate ring storage plus one output block per route at 128 MiB.
// Include the output width even if the source is mono.
const AUDIO_SAMPLE_BUDGET: usize = 128 * 1024 * 1024 / size_of::<f32>();

fn route_capacity(
    frames: usize,
    input: usize,
    output: usize,
    remaining: &mut usize,
) -> Result<usize, AppError> {
    let invalid = || {
        AppError::config(format!(
            "invalid or excessive audio buffer allocation ({frames} frames, {input} input and {output} output channels)"
        ))
    };
    if frames == 0 || input == 0 || output == 0 {
        return Err(invalid());
    }
    let capacity = frames
        .checked_mul(input)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(invalid)?;
    *remaining = remaining
        .checked_sub(capacity)
        .and_then(|n| n.checked_sub(frames.checked_mul(output)?))
        .ok_or_else(invalid)?;
    Ok(capacity)
}

// ─── Input stream ────────────────────────────────────────────────────────

use crate::meter::StreamMeters;
#[cfg(feature = "route-profile")]
#[path = "route_profile.rs"]
pub(crate) mod route_profile;
#[cfg(feature = "route-profile")]
type RoutePeriod = route_profile::Profile;
#[cfg(not(feature = "route-profile"))]
type RoutePeriod = RouteClock;

#[derive(Default)]
pub(crate) struct RouteClock {
    period: AtomicUsize,
    expired_end: AtomicUsize,
}

impl std::ops::Deref for RouteClock {
    type Target = AtomicUsize;
    fn deref(&self) -> &Self::Target {
        &self.period
    }
}

macro_rules! timed_callback {
    ($state:expr,$frames:expr,$time:expr,|$s:ident| $body:expr) => {{
        #[cfg(feature = "route-profile")]
        {
            $state.profiled($frames, $time, |$s| $body)
        }
        #[cfg(not(feature = "route-profile"))]
        {
            let $s = $state;
            $body
        }
    }};
}

fn stream_error(bank: &MeterBank, input: bool, err: cpal::Error) {
    match err.kind() {
        cpal::ErrorKind::Xrun => bank.xrun(input),
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated => {
            bank.invalidate_streams();
        }
        _ => {
            let direction = if input { "input" } else { "output" };
            tracing::warn!("{direction} stream error: {err}");
        }
    }
}

struct RouteProducer {
    lost: usize,
    producer: HeapProd<f32>,
    input_frames: Arc<RoutePeriod>,
}

impl RouteProducer {
    fn expire(&self) {
        if !self.producer.is_empty() {
            self.input_frames
                .expired_end
                .store(self.producer.write_index() + 1, Ordering::Release);
        }
    }

    fn publish(&mut self, samples: &[f32], channels: usize, meters: &StreamMeters) {
        #[cfg(feature = "route-profile")]
        self.input_frames
            .stamp(&self.producer, samples.len(), channels);
        let written = self.producer.push_slice(samples);
        if written != 0 {
            self.lost = 0;
        }
        let missing = samples.len() - written;
        if missing == 0 {
            return;
        }
        #[cfg(feature = "route-profile")]
        self.input_frames.dropped(missing / channels);
        meters.dropped(missing / channels);
        // Distinguish ordinary jitter from a sink missing an entire ring
        // while already full. Only the consumer may release occupied slots.
        let capacity = self.producer.capacity().get();
        // A partial write resets the gap at its last accepted sample,
        // then starts a new gap with the unwritten tail.
        let lost = self.lost.saturating_add(missing);
        if self.lost < capacity && lost >= capacity {
            self.expire();
        }
        self.lost = lost;
    }

    fn period(&self, frames: usize) {
        // Preserve full device periods across integer conversion chunks.
        let previous = self.input_frames.load(Ordering::Relaxed);
        if frames > previous || (frames < previous && self.producer.is_empty()) {
            self.input_frames.store(frames, Ordering::Relaxed);
        }
    }
}

// Route indices are dense. Track each old occurrence directly instead of
// scanning all previous matches for every candidate in a parallel bundle.
fn claim_route(
    old_routes: &[crate::validate::ValidatedRoute],
    route: &crate::validate::ValidatedRoute,
    src: &[usize],
    dst: &[usize],
    claimed: &mut [bool],
) -> Option<(usize, usize, usize)> {
    let (a, &old) = src
        .iter()
        .enumerate()
        .find(|&(_, &j)| !claimed[j] && old_routes[j] == *route)?;
    let b = dst.iter().position(|&j| j == old)?;
    claimed[old] = true;
    Some((old, a, b))
}

fn same_stream_slots(old: &[usize], new: &[usize], previous: &HashMap<usize, usize>) -> bool {
    old.len() == new.len()
        && new
            .iter()
            .zip(old)
            .all(|(next, prior)| previous.get(next) == Some(prior))
}

struct InputState {
    requires_bank: bool,
    bank: Option<crate::composite::Bank>,
    #[cfg(target_os = "macos")]
    taps: Vec<inline_monitor::Tap>,
    producers: Vec<RouteProducer>,
    channels: usize,
    meters: StreamMeters,
}

impl InputState {
    fn begin_block(&self, frames: usize) {
        self.meters.input_callback(frames);
        for route in &self.producers {
            route.period(frames);
        }
        #[cfg(target_os = "macos")]
        for tap in &self.taps {
            tap.period(frames);
        }
    }

    fn push(&mut self, samples: &[f32]) {
        if self.requires_bank != self.bank.is_some() {
            return;
        }
        if let Some(bank) = self.bank.as_mut() {
            if !bank.matches(self.producers.len(), self.channels) || crate::daemon::blocked() {
                return;
            }
            for chunk in samples.chunks(bank.block_samples) {
                bank.render(chunk);
                if crate::daemon::blocked() {
                    return;
                }
                for (i, route) in self.producers.iter_mut().enumerate() {
                    route.publish(bank.output(i, chunk), self.channels, &self.meters);
                }
            }
        } else {
            for route in &mut self.producers {
                route.publish(samples, self.channels, &self.meters);
            }
        }
        #[cfg(target_os = "macos")]
        for tap in &mut self.taps {
            tap.push(samples, self.channels, &self.meters);
        }
        self.meters.update(samples);
    }

    fn process(&mut self, data: &[f32]) {
        let frames = data.len() / self.channels;
        if frames > 0 {
            self.begin_block(frames);
            self.push(&data[..frames * self.channels]);
        }
    }

    fn process_integer<T: ToF32>(&mut self, data: &[T], scratch: &mut [f32]) {
        let frames = data.len() / self.channels;
        if frames == 0 {
            return;
        }
        self.begin_block(frames);
        for chunk in data[..frames * self.channels].chunks(scratch.len()) {
            for (dst, src) in scratch.iter_mut().zip(chunk) {
                *dst = src.to_f32();
            }
            self.push(&scratch[..chunk.len()]);
        }
    }
}

fn input_error(meter_bank: &MeterBank, invalid: &AtomicBool, err: cpal::Error) {
    if matches!(
        err.kind(),
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
    ) {
        invalid.store(true, Ordering::Release);
    }
    stream_error(meter_bank, true, err)
}

#[allow(clippy::too_many_arguments)]
fn build_input_stream(
    device: &Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    mut state: Callback<InputState>,
    invalid: Arc<AtomicBool>,
    meter_bank: Arc<MeterBank>,
    buffer_frames: usize,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    #[cfg(target_os = "macos")]
    crate::devices::require_input(device)?;
    let err_fn = move |err| input_error(&meter_bank, &invalid, err);
    macro_rules! integer_stream {
        ($ty:ty) => {{
            let mut scratch = vec![0.; buffer_frames * channels];
            device.build_input_stream(
                config,
                move |data: &[$ty], _info: &InputCallbackInfo| {
                    timed_callback!(
                        state.begin(),
                        data.len() / channels,
                        route_profile::nanos(_info.timestamp().capture),
                        |s| s.process_integer(data, &mut scratch)
                    )
                },
                err_fn,
                None,
            )
        }};
    }
    match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _info: &InputCallbackInfo| {
                timed_callback!(
                    state.begin(),
                    data.len() / channels,
                    route_profile::nanos(_info.timestamp().capture),
                    |s| s.process(data)
                )
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => integer_stream!(i16),
        SampleFormat::U16 => integer_stream!(u16),
        SampleFormat::I32 => integer_stream!(i32),
        _ => Err(cpal::Error::new(cpal::ErrorKind::UnsupportedConfig)),
    }
}

// ─── Output stream ───────────────────────────────────────────────────────

struct OutputState {
    #[cfg(target_os = "macos")]
    alternates: Vec<inline_monitor::Alternate>,
    consumers: Vec<ConsumerEntry>,
    routes: Vec<RouteMixMeta>,
    channels: usize,
    meters: StreamMeters,
    fx: Option<crate::composite::OutputFx>,
    limiter: Option<PeakLimiter>,
    buffer_frames: usize,
}

impl ConsumerEntry {
    fn discard_expired(&mut self) -> usize {
        if self.input_frames.expired_end.load(Ordering::Acquire) == 0 {
            return 0;
        }
        let end = self.input_frames.expired_end.swap(0, Ordering::Acquire) - 1;
        // ringbuf cursors wrap at twice the capacity. Preserve any fresh
        // writes between the overflow and this callback.
        let modulus = self.consumer.capacity().get() * 2;
        let stale = (end + modulus - self.consumer.read_index()) % modulus;
        if let Some(run) = &mut self.zero {
            run.discard();
        }
        if stale == 0 || stale > self.consumer.occupied_len() {
            return 0;
        }
        self.consumer.skip(stale);
        self.fade_in = true;
        self.surplus_blocks = 0;
        #[cfg(feature = "route-profile")]
        self.input_frames
            .discarded
            .fetch_add(stale / self.channels, Ordering::Relaxed);
        stale / self.channels
    }

    fn fade_fresh(&mut self, frames: usize) {
        if !self.fade_in || self.consumer.is_empty() {
            return;
        }
        self.fade_in = false;
        let (first, second) = self.consumer.as_mut_slices();
        let len = frames.min(16);
        for (i, x) in first
            .iter_mut()
            .chain(second)
            .take(len * self.channels)
            .enumerate()
        {
            *x *= (1 + i / self.channels) as f32 / len as f32;
        }
    }

    // Keep a recovered period through a burst of late callbacks. Never wait for
    // it to fill, and never relax the hard queue limit in begin_block.
    fn note_shortage(&mut self, frames: usize) {
        if frames <= 64 {
            self.jitter_hold = 48_000 * 30;
            self.surplus_blocks = 0;
        }
    }

    // One late callback can leave an extra period queued indefinitely. Only
    // reclaim it after sustained surplus and at a quiet splice on every channel.
    // At 15 frames / 48 kHz, observe 320 ms of callbacks before intervening.
    fn quiet_surplus(&mut self, frames: usize, steady: bool) -> bool {
        if self.jitter_hold > 0 {
            self.jitter_hold = self.jitter_hold.saturating_sub(frames);
            return false;
        }
        if !steady {
            self.surplus_blocks = 0;
            return false;
        }
        self.surplus_blocks = self.surplus_blocks.saturating_add(1);
        if self.surplus_blocks < 1024 {
            return false;
        }
        let (a, b) = self.consumer.as_slices();
        // Loopbacks share the host clock. A quiet *signal* can still contain
        // meaningful bits. Reclaim a spare period only at digital silence.
        let threshold = if self.digital_loopback { 0. } else { 0.001 };
        let quiet = a
            .iter()
            .chain(b)
            .take(2 * frames * self.channels)
            .all(|x| x.abs() <= threshold);
        if quiet {
            self.surplus_blocks = 0;
        }
        quiet
    }

    // Only the consumer owns occupied slots. Blend in place before releasing
    // them so a wrapped ring and integer scratch chunks use the same fade.
    #[cold]
    fn recover(&mut self, stale: usize, frames: usize) {
        let (left, right) = self.consumer.as_mut_slices();
        let offset = stale * self.channels;
        let fade = frames.min(stale).min(16);
        for frame in 0..fade {
            let t = (frame + 1) as f32 / (fade + 1) as f32;
            for ch in 0..self.channels {
                let i = frame * self.channels + ch;
                let old = if i < left.len() {
                    left[i]
                } else {
                    right[i - left.len()]
                };
                let new = if i + offset < left.len() {
                    &mut left[i + offset]
                } else {
                    &mut right[i + offset - left.len()]
                };
                if old.is_finite() && new.is_finite() {
                    *new = old * (1. - t) + *new * t;
                }
            }
        }
        self.consumer.skip(offset);
    }
}

impl OutputState {
    // Attenuation belongs to the output, including any uninterrupted sources
    // that keep playing through a cable edit or an inline fallback.
    fn update_limiter(&mut self, enabled: bool, fresh: &mut Option<PeakLimiter>) {
        if self.limiter.is_some() != enabled {
            std::mem::swap(&mut self.limiter, fresh);
        }
    }

    fn begin_block(&mut self, frames: usize) {
        self.meters.output_callback(frames);
        for route in &mut self.consumers {
            let expired = route.discard_expired();
            if expired > 0 {
                self.meters.trimmed(expired);
            }
        }
        #[cfg(target_os = "macos")]
        for alt in &mut self.alternates {
            alt.select(&mut self.consumers[alt.index], frames);
        }
        for route in &mut self.consumers {
            let queued = route.consumer.occupied_len() / route.channels;
            // Acquire the end marker *after* observing the write cursor.
            // A producer may have expired the old session and appended fresh
            // PCM since selection. Never crossfade across that boundary.
            if route.input_frames.expired_end.load(Ordering::Acquire) != 0 {
                continue;
            }
            #[cfg(feature = "route-profile")]
            route.input_frames.output(queued);
            // Allow one jitter period, plus a partial burst for unequal periods.
            let input = route.input_frames.load(Ordering::Relaxed);
            let period = self.buffer_frames.max(frames).max(input);
            let reserve = frames + period;
            let tolerance = if input == frames && frames == period {
                0
            } else {
                period
            };
            // Tiny loopback blocks can arrive a callback late during a device
            // change. Start once with a spare block and keep it through edits.
            // Only the new route waits. Never pause an already running route.
            if route.priming {
                if queued < reserve && period <= 32 {
                    continue;
                }
                route.priming = false;
            }
            if route.digital_loopback && period <= 32 && queued <= reserve + tolerance {
                continue;
            }
            if let Some(run) = &mut route.zero
                && run.frames != 0
                && (run.frames != frames || tolerance != 0 || queued > frames)
            {
                run.discard();
            }
            if route.quiet_surplus(frames, tolerance == 0 && queued == reserve) {
                if let Some(run) = &mut route.zero {
                    let (a, b) = route.consumer.as_slices();
                    if let Some(&sample) = a.first()
                        && a.len() + b.len() == 2 * frames * route.channels
                        && a.iter().chain(b).all(|x| x.to_bits() == 0)
                    {
                        // Keep a run-length encoded period instead of trimming.
                        // The physical cursor advances exactly as before.
                        run.save(frames, sample);
                        route.consumer.skip(frames * route.channels);
                        continue;
                    }
                }
                route.recover(frames, frames);
                #[cfg(feature = "route-profile")]
                route.input_frames.quiet(frames);
                self.meters.trimmed(frames);
            } else if queued > reserve + tolerance {
                route.recover(queued - reserve, frames);
                #[cfg(feature = "route-profile")]
                route
                    .input_frames
                    .excess
                    .fetch_add(queued - reserve, Ordering::Relaxed);
                self.meters.trimmed(queued - reserve);
            }
        }
    }

    fn mix(&mut self, data: &mut [f32]) {
        let mut initialized = false;
        let mut complete = true;
        for (route, meta) in self.consumers.iter_mut().zip(&self.routes) {
            #[cfg(target_os = "macos")]
            if !meta.valid() {
                if let Some(run) = &mut route.zero {
                    run.discard();
                }
                // Discard the revoked stream, including an inline return.
                // Other consumers of the same output continue to mix.
                let queued = route.consumer.occupied_len();
                route.consumer.skip(queued);
                continue;
            }
            if route.priming {
                complete = false;
                continue;
            }
            // Never wait or reorder sources. An empty route can become
            // readable while preparing its silence fallback. Fetch the
            // cursor once more after doing that work, before mixing.
            let frames = data.len() / self.channels;
            let (first, second) = route.consumer.as_slices();
            let retry = first.is_empty() && second.is_empty();
            if retry && !initialized {
                // Prepare the retained period before checking for a late write.
                data.fill(
                    route
                        .zero
                        .as_ref()
                        .filter(|r| r.frames != 0)
                        .map_or(0., |r| r.sample),
                );
                initialized = true;
            }
            // Revocation can race with selection on an independent sink.
            let (first, second) = if retry
                || route.fade_in
                || route.input_frames.expired_end.load(Ordering::Acquire) != 0
            {
                let expired = route.discard_expired();
                if expired > 0 {
                    self.meters.trimmed(expired);
                }
                route.fade_fresh(frames);
                let (a, b) = route.consumer.as_slices();
                #[cfg(feature = "route-profile")]
                if retry {
                    let recovered = ((a.len() + b.len()) / route.channels).min(frames);
                    if recovered != 0 {
                        let active = a
                            .iter()
                            .chain(b)
                            .take(recovered * route.channels)
                            .any(|x| *x != 0.);
                        if active {
                            route
                                .input_frames
                                .recovered_active
                                .fetch_add(recovered, Ordering::Relaxed);
                        }
                        route
                            .input_frames
                            .recovered
                            .fetch_add(recovered, Ordering::Relaxed);
                    }
                }
                (a, b)
            } else {
                (first, second)
            };
            #[cfg(feature = "route-profile")]
            route.input_frames.read(
                &route.consumer,
                route.channels,
                (first, second),
                data.len() / self.channels,
            );
            if let Some(run) = &mut route.zero
                && run.frames != 0
            {
                let n = first.len() + second.len();
                if run.frames != frames || route.input_frames.load(Ordering::Relaxed) != frames {
                    run.discard();
                } else if n == 0 {
                    // Read the actual saved zero period. Keep charging every
                    // late frame to the original shortage meter.
                    self.meters.starved(frames);
                    #[cfg(feature = "route-profile")]
                    route.input_frames.short(frames);
                    complete = false;
                    let sample = run.consume();
                    route.note_shortage(frames);
                    if !initialized {
                        data.fill(sample);
                        initialized = true;
                    }
                    // In an initialized mix the saved run is the additive identity.
                    continue;
                } else if n != frames * route.channels
                    || first.iter().chain(second).any(|x| x.to_bits() != 0)
                {
                    run.discard();
                }
            }
            let mut dst = &mut *data;
            for src in [first, second] {
                let frames = (src.len() / route.channels).min(dst.len() / self.channels);
                if frames == 0 {
                    break;
                }
                let (out, rest) = dst.split_at_mut(frames * self.channels);
                let render = if initialized {
                    render_route::<true>
                } else {
                    render_route::<false>
                };
                render(
                    &src[..frames * route.channels],
                    route.channels,
                    out,
                    self.channels,
                    &meta.from_channels,
                    &meta.to_channels,
                    meta.gain,
                );
                dst = rest;
            }
            if !initialized {
                dst.fill(0.);
                initialized = true;
            }
            let remaining = dst.len();
            complete &= remaining == 0;
            // An output may start before its source has delivered any audio.
            if remaining >= self.channels && route.input_frames.load(Ordering::Relaxed) != 0 {
                #[cfg(feature = "route-profile")]
                route.input_frames.short(remaining / self.channels);
                self.meters.starved(remaining / self.channels);
                route.note_shortage(frames);
            }
            route
                .consumer
                .skip((data.len() - remaining) / self.channels * route.channels);
        }
        if !initialized {
            data.fill(0.);
        }
        if let Some(fx) = &mut self.fx {
            complete &= fx.process(data);
            // A stateful mix may still contain a revoked source even when
            // its consumer is empty. Rebuild before resuming the mix.
            #[cfg(target_os = "macos")]
            if self.routes.iter().any(|meta| !meta.valid()) {
                fx.failed.store(true, Ordering::Release);
                data.fill(0.);
                complete = false;
            }
        }
        if let Some(limiter) = &mut self.limiter {
            limiter.process(data, self.channels);
        }
        self.meters.update_block(data, initialized && complete);
    }

    fn process(&mut self, data: &mut [f32]) {
        let frames = data.len() / self.channels;
        if frames > 0 {
            self.begin_block(frames);
        }
        self.mix(data);
    }

    fn process_integer<T: FromF32>(&mut self, data: &mut [T], scratch: &mut [f32]) {
        let frames = data.len() / self.channels;
        if frames > 0 {
            self.begin_block(frames);
        }
        for chunk in data.chunks_mut(scratch.len()) {
            let mix = &mut scratch[..chunk.len()];
            self.mix(mix);
            for (dst, src) in chunk.iter_mut().zip(mix) {
                *dst = T::from_f32(*src);
            }
        }
        if self
            .fx
            .as_ref()
            .is_some_and(|fx| fx.failed.load(Ordering::Relaxed))
        {
            for dst in data {
                *dst = T::from_f32(0.);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_output_stream(
    device: &Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    mut state: Callback<OutputState>,
    invalid: Arc<AtomicBool>,
    meter_bank: Arc<MeterBank>,
    buffer_frames: usize,
) -> Result<cpal::Stream, cpal::Error> {
    #[cfg(target_os = "macos")]
    let endpoint = crate::headphones::output_id(device.id()?.id())?;
    let blocked = move || {
        #[cfg(target_os = "macos")]
        if crate::headphones::gated(endpoint) {
            return true;
        }
        crate::daemon::blocked()
    };
    let channels = config.channels as usize;
    let err_fn = move |err: cpal::Error| {
        if matches!(
            err.kind(),
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
        ) {
            invalid.store(true, Ordering::Release);
        }
        stream_error(&meter_bank, false, err)
    };
    macro_rules! integer_stream {
        ($ty:ty) => {{
            let mut scratch = vec![0.; buffer_frames.max(1) * channels];
            device.build_output_stream(
                config,
                move |data: &mut [$ty], _info: &OutputCallbackInfo| {
                    if blocked() {
                        data.fill(<$ty as FromF32>::from_f32(0.));
                        return;
                    }
                    timed_callback!(
                        state.begin(),
                        data.len() / channels,
                        route_profile::nanos(_info.timestamp().playback),
                        |s| s.process_integer(data, &mut scratch)
                    );
                    if blocked() {
                        data.fill(<$ty as FromF32>::from_f32(0.));
                    }
                },
                err_fn,
                None,
            )
        }};
    }
    match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _info: &OutputCallbackInfo| {
                if blocked() {
                    data.fill(0.);
                } else {
                    timed_callback!(
                        state.begin(),
                        data.len() / channels,
                        route_profile::nanos(_info.timestamp().playback),
                        |s| s.process(data)
                    );
                    if blocked() {
                        data.fill(0.);
                    }
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => integer_stream!(i16),
        SampleFormat::U16 => integer_stream!(u16),
        SampleFormat::I32 => integer_stream!(i32),
        _ => Err(cpal::Error::new(cpal::ErrorKind::UnsupportedConfig)),
    }
}

// ─── Sample conversion traits ───────────────────────────────────────────

trait ToF32 {
    fn to_f32(&self) -> f32;
}

impl ToF32 for i16 {
    fn to_f32(&self) -> f32 {
        *self as f32 / 32768.0
    }
}

impl ToF32 for u16 {
    fn to_f32(&self) -> f32 {
        (*self as f32 - 32768.0) / 32768.0
    }
}

impl ToF32 for i32 {
    fn to_f32(&self) -> f32 {
        *self as f32 / 2147483648.0
    }
}

// Floating-point casts saturate at both rails. Round before biasing unsigned PCM
// so that negative half steps are symmetric and NaN maps to silence.
trait FromF32: Sized {
    fn from_f32(x: f32) -> Self;
}

impl FromF32 for i16 {
    fn from_f32(x: f32) -> Self {
        (x * 32768.).round() as i16
    }
}

impl FromF32 for u16 {
    fn from_f32(x: f32) -> Self {
        (i16::from_f32(x) as u16) ^ 0x8000
    }
}

impl FromF32 for i32 {
    fn from_f32(x: f32) -> Self {
        (x * 2147483648.).round() as i32
    }
}

#[cfg(test)]
mod callback_tests {
    include!("callback_replay.rs");
    use super::*;

    fn streams(count: usize) -> (InputState, Vec<OutputState>) {
        let meters = || StreamMeters::new(&MeterBank::empty(), "test", 2, 2, false);
        let mut input = InputState {
            requires_bank: false,
            bank: None,
            #[cfg(target_os = "macos")]
            taps: Vec::new(),
            producers: vec![],
            channels: 2,
            meters: meters(),
        };
        let outputs = (0..count)
            .map(|_| {
                let (producer, consumer) = HeapRb::new(32).split();
                let input_frames = Arc::new(RoutePeriod::default());
                input.producers.push(RouteProducer {
                    lost: 0,
                    producer,
                    input_frames: input_frames.clone(),
                });
                OutputState {
                    #[cfg(target_os = "macos")]
                    alternates: Vec::new(),
                    consumers: vec![ConsumerEntry {
                        consumer,
                        channels: 2,
                        input_frames,
                        surplus_blocks: 0,
                        jitter_hold: 0,
                        zero: None,
                        fade_in: false,
                        digital_loopback: false,
                        priming: false,
                    }],
                    routes: vec![RouteMixMeta {
                        leased: Default::default(),
                        from_channels: vec![1, 2],
                        to_channels: vec![1, 2],
                        gain: 1.,
                    }],
                    channels: 2,
                    meters: meters(),
                    fx: None,
                    limiter: None,
                    buffer_frames: 4,
                }
            })
            .collect();
        (input, outputs)
    }

    #[test]
    fn processor_reuse_requires_identical_local_endpoint_order() {
        let previous = HashMap::from([(1, 4), (5, 9)]);
        assert!(same_stream_slots(&[4, 9], &[1, 5], &previous));
        assert!(!same_stream_slots(&[4, 9], &[5, 1], &previous));
        assert!(!same_stream_slots(&[4, 9], &[1, 3], &previous));
        assert!(!same_stream_slots(&[4, 9], &[1], &previous));
    }

    #[test]
    fn missing_processor_does_not_publish_raw_input() {
        let (mut input, outputs) = streams(1);
        input.requires_bank = true;
        input.process(&[0.75; 8]);
        assert!(outputs[0].consumers[0].consumer.is_empty());
        input.requires_bank = false;
        input.process(&[0.75; 8]);
        assert_eq!(outputs[0].consumers[0].consumer.occupied_len(), 8);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn lease_expiry_discards_only_controlled_samples_from_shared_output() {
        let (mut mic, mut outputs) = streams(1);
        let (mut music, mut second) = streams(1);
        let out = &mut outputs[0];
        out.routes[0].leased[0] = Some(crate::provider::RouteControl {
            clock: Default::default(),
            shared: false,
        });
        out.consumers.append(&mut second[0].consumers);
        out.routes.append(&mut second[0].routes);
        mic.process(&[0.75; 8]);
        music.process(&[0.125; 8]);
        let mut dst = [0.; 8];
        out.process(&mut dst);
        assert_eq!(dst, [0.125; 8]);
        assert_eq!(out.consumers[0].consumer.occupied_len(), 0);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn controlled_to_controlled_requires_both_original_generations() {
        let (_, mut output) = streams(1);
        let meta = &mut output[0].routes[0];
        let fresh = || crate::provider::RouteControl {
            shared: false,
            clock: Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX - 1)),
        };
        for side in 0..2 {
            meta.leased = [Some(fresh()), Some(fresh())];
            assert!(meta.valid());
            meta.leased[side]
                .as_ref()
                .unwrap()
                .clock
                .store(0, Ordering::Release);
            assert!(!meta.valid());
            let replacement = fresh();
            assert!(meta.leased[side].as_ref().unwrap() != &replacement);
            assert!(!meta.valid());
        }
    }
    fn output_gain(db: f32, frames: usize) -> crate::composite::OutputFx {
        use audiorouter_core::composite::Instance;
        let mut instance = Instance {
            id: "post".into(),
            definition: toml::from_str(include_str!("../design/graph/voice.toml")).unwrap(),
            values: Default::default(),
        };
        let def = &mut instance.definition;
        def.controls.clear();
        def.nodes.truncate(1);
        def.nodes[0].gain_db = Some(db);
        def.edges.remove(1);
        def.edges[1].from = ["trim".into(), "out".into()];
        crate::composite::OutputFx::prepare(&instance, frames, 2, &mut (4 * frames), &mut 0)
            .unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn revoked_source_closes_post_mix_until_reprepared() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.fx = Some(output_gain(0., 4));
        output.routes[0].leased[0] = Some(crate::provider::RouteControl {
            clock: Default::default(),
            shared: false,
        });
        let mut samples = [1.; 8];
        input.process(&[0.75; 8]);
        output.process(&mut samples);
        assert_eq!(samples, [0.; 8]);
        output.routes[0].leased[0] = None;
        input.process(&[0.75; 8]);
        output.process(&mut samples);
        assert_eq!(samples, [0.; 8]);
        output.fx = Some(output_gain(0., 4));
        input.process(&[0.25; 8]);
        output.process(&mut samples);
        assert_eq!(samples, [0.25; 8]);
    }

    #[test]
    fn output_fx_attenuates_sum_before_limiting_and_can_be_removed() {
        let (mut input, mut outputs) = streams(2);
        let mut other = outputs.pop().unwrap();
        let output = &mut outputs[0];
        output.consumers.append(&mut other.consumers);
        output.routes.append(&mut other.routes);
        output.limiter = Some(PeakLimiter::new(48_000));
        output.fx = Some(output_gain(-6., 3));
        input.process(&[0.75; 8]);
        let mut samples = [0.; 8];
        output.process(&mut samples);
        assert!(
            samples
                .iter()
                .all(|s| (*s - 1.5 * audiorouter_core::composite::linear_gain(-6.)).abs() < 1e-6)
        );
        let retired_flag = Arc::downgrade(&output.fx.as_ref().unwrap().failed);
        let (mut edits, mut callback, mut retired) = live_graph::channel(outputs.pop().unwrap());
        let mut replacement = None;
        assert!(
            edits
                .try_push(Box::new(move |state| {
                    std::mem::swap(&mut state.fx, &mut replacement);
                }))
                .is_ok()
        );
        input.process(&[0.75; 8]);
        callback.begin().process(&mut samples);
        assert_eq!(samples, [1.; 8]);
        assert!(retired_flag.upgrade().is_some());
        drop(retired.try_pop().unwrap());
        assert!(retired_flag.upgrade().is_none());
    }

    // Exercise the actual stereo queue and output callback without HAL.
    // Keep the bit checks and timing collection outside the measured region.
    fn replay_output(frames: usize, blocks: usize, transparent_fx: bool) -> Vec<u64> {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.buffer_frames = frames;
        output.fx = transparent_fx.then(|| output_gain(0., frames));
        let (producer, consumer) = HeapRb::<f32>::new(frames * 8).split();
        input.producers[0].producer = producer;
        output.consumers[0].consumer = consumer;
        let mut src = vec![0.; frames * 2];
        let mut dest = vec![0.; frames * 2];
        let mut timing = Vec::with_capacity(blocks);
        for block in 0..blocks {
            for (i, sample) in src.iter_mut().enumerate() {
                *sample = (((block + 1) * 31 + i) % 513) as f32 / 512. - 0.5;
            }
            let start = std::time::Instant::now();
            input.process(std::hint::black_box(&src));
            output.process(&mut dest);
            timing.push(start.elapsed().as_nanos() as u64);
            assert!(
                src.iter()
                    .zip(&dest)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
        }
        timing
    }

    #[test]
    fn output_pcm_bit_exact_with_and_without_unity_fx() {
        for frames in [1, 14, 15, 16, 32, 64, 128, 255, 256, 257, 480] {
            for enabled in [false, true] {
                replay_output(frames, 20, enabled);
            }
        }
    }

    #[test]
    #[ignore = "offline post-mix callback timing"]
    fn output_fx_replay() {
        for frames in [15, 32, 64, 128, 256] {
            for enabled in [false, true] {
                let mut timing = replay_output(frames, 101_000, enabled);
                let samples = &mut timing[1_000..];
                samples.sort_unstable();
                let deadline = (frames as u64 * 1_000_000_000) / 48_000;
                let late = samples.iter().filter(|&&t| t > deadline).count();
                println!(
                    "frames={frames} unity_fx={enabled} p50/p95/p99/p99.9/max ns={}/{}/{}/{}/{} late={late}",
                    samples[50_000],
                    samples[95_000],
                    samples[99_000],
                    samples[99_900],
                    samples[99_999]
                );
            }
        }
    }

    #[test]
    fn output_limiter_is_applied_after_aliases_are_summed() {
        for enabled in [false, true] {
            let (mut input, mut outputs) = streams(2);
            let mut other = outputs.pop().unwrap();
            let output = &mut outputs[0];
            output.consumers.append(&mut other.consumers);
            output.routes.append(&mut other.routes);
            output.limiter = enabled.then(|| PeakLimiter::new(48_000));
            input.process(&[0.75; 8]);
            let mut samples = [0.; 8];
            output.process(&mut samples);
            assert_eq!(samples, [if enabled { 1. } else { 1.5 }; 8]);
        }
    }

    #[test]
    fn output_limiter_scales_summed_channels_without_delaying_the_first_frame() {
        let (mut input, mut outputs) = streams(2);
        let mut other = outputs.pop().unwrap();
        let output = &mut outputs[0];
        output.consumers.append(&mut other.consumers);
        output.routes.append(&mut other.routes);
        output.limiter = Some(PeakLimiter::new(48_000));
        input.process(&[1., -0.25, 0., 0., 0., 0., 0., 0.]);
        let mut samples = [0.; 8];
        output.process(&mut samples);
        assert_eq!(samples, [1., -0.25, 0., 0., 0., 0., 0., 0.]);
        assert!(output.consumers.iter().all(|r| r.consumer.is_empty()));
        output.limiter = None;
        input.process(&[1., -0.25]);
        output.process(&mut samples[..2]);
        assert_eq!(&samples[..2], &[2., -0.5]);
    }

    #[test]
    fn integer_limiter_keeps_timing_across_conversion_chunks() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.limiter = Some(PeakLimiter::new(48_000));
        input.process(&[2., -0.5, 0., 0., 0.5, -0.25, 0., 0.]);
        let mut samples = [0i16; 8];
        output.process_integer(&mut samples, &mut [0.; 4]);
        assert_eq!(samples, [i16::MAX, -8192, 0, 0, 8192, -4096, 0, 0]);
        assert!(output.consumers[0].consumer.is_empty());
    }

    #[test]
    fn first_route_overwrites_both_ring_slices_and_silences_underruns() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        input.process(&[0.5; 30]);
        output.mix(&mut [0.; 30]);
        input.process(&[1., 2., 3., f32::NAN, 5., 6.]);
        let mut dst = [f32::NAN; 9];
        output.mix(&mut dst);
        assert_eq!(dst, [1., 2., 3., 0., 5., 6., 0., 0., 0.]);
        output.consumers[0].priming = true;
        output.mix(&mut dst);
        assert_eq!(dst, [0.; 9]);
        dst.fill(f32::NAN);
        output.consumers.clear();
        output.routes.clear();
        output.mix(&mut dst);
        assert_eq!(dst, [0.; 9]);
    }

    #[test]
    fn live_cable_edits_preserve_output_attenuation_until_disabled() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.update_limiter(true, &mut Some(PeakLimiter::new(48_000)));
        input.process(&[4.; 2]);
        output.process(&mut [0.; 2]);
        let (_silent, mut extra) = streams(1);
        output.consumers.append(&mut extra[0].consumers);
        output.routes.append(&mut extra[0].routes);
        for count in [2, 1] {
            output.consumers.truncate(count);
            output.routes.truncate(count);
            output.update_limiter(true, &mut None);
            input.process(&[0.5; 2]);
            let mut data = [0.; 2];
            output.process(&mut data);
            assert_eq!(data, [0.125; 2]);
        }
        output.update_limiter(false, &mut None);
        output.update_limiter(true, &mut Some(PeakLimiter::new(48_000)));
        input.process(&[0.5; 2]);
        let mut data = [0.; 2];
        output.process(&mut data);
        assert_eq!(data, [0.5; 2]);
    }

    #[test]
    fn continuous_samples_across_live_fanout_and_fanin_edits() {
        let (input, mut outputs) = streams(1);
        let (mut tx, mut input, mut retired_in) = live_graph::channel(input);
        let (mut rx, mut output, mut retired_out) = live_graph::channel(outputs.remove(0));
        let block = |n: usize| std::array::from_fn::<_, 8, _>(|i| (8 * n + i) as f32);
        input.begin().process(&block(0));
        let mut sink = [0.; 8];
        for n in 0..128 {
            // Add a second sink for the same input and a silent source for
            // the same output. Both are inserted before the live route.
            let add = n % 2 == 0;
            let (mut extra, _sink) = streams(1);
            let (_silent, mut extra_outputs) = streams(1);
            let mut extra_sink = extra_outputs.remove(0);
            let mut src = if add {
                Rewire::new(1, [Ok(extra.producers.remove(0)), Err(0)])
            } else {
                Rewire::new(2, [Err(1)])
            };
            let mut dst = if add {
                Rewire::new(1, [Ok(extra_sink.consumers.remove(0)), Err(0)])
            } else {
                Rewire::new(2, [Err(1)])
            };
            let mut meta: Vec<_> = (0..if add { 2 } else { 1 })
                .map(|_| RouteMixMeta {
                    leased: Default::default(),
                    from_channels: vec![1, 2],
                    to_channels: vec![1, 2],
                    gain: 1.,
                })
                .collect();
            assert!(
                tx.try_push(Box::new(move |state| src.apply(&mut state.producers)))
                    .is_ok()
            );
            assert!(
                rx.try_push(Box::new(move |state| {
                    dst.apply(&mut state.consumers);
                    std::mem::swap(&mut state.routes, &mut meta);
                }))
                .is_ok()
            );
            // The two callback clocks can observe their edits in either order.
            if n % 4 < 2 {
                input.begin().process(&block(n + 1));
                output.begin().process(&mut sink);
            } else {
                output.begin().process(&mut sink);
                input.begin().process(&block(n + 1));
            }
            assert_eq!(sink, block(n));
            assert!(retired_in.try_pop().is_some());
            assert!(retired_out.try_pop().is_some());
        }
    }

    #[test]
    fn unequal_periods_jitter_and_wrap_preserve_samples() {
        let (mut input, mut outputs) = streams(1);
        let data: Vec<_> = (1..=56).map(|x| x as f32).collect();
        let (mut written, mut read) = (0, 0);
        for (push, pull) in [(16, 4), (0, 8), (12, 6), (8, 14), (8, 4), (12, 20)] {
            input.process(&data[written..written + push]);
            written += push;
            let mut out = vec![0.; pull];
            outputs[0].process(&mut out);
            assert_eq!(out, data[read..read + pull]);
            read += pull;
        }
    }

    #[test]
    fn short_tail_after_large_burst_does_not_trigger_recovery() {
        let (mut input, mut outputs) = streams(1);
        input.process(&[1.; 24]);
        input.process(&[2.; 2]);
        let mut out = [0.; 2];
        for x in [1.; 12].into_iter().chain([2.]) {
            outputs[0].process(&mut out);
            assert_eq!(out, [x; 2]);
        }
    }

    #[test]
    fn wrapped_fanout_keeps_stereo_mono_and_duplicated_left_bit_exact() {
        let (mut input, mut outputs) = streams(3);
        outputs[1].channels = 1;
        outputs[1].routes[0].from_channels = vec![1];
        outputs[1].routes[0].to_channels = vec![1];
        outputs[2].routes[0].from_channels = vec![1, 1];
        for block in 0..32 {
            let pcm = std::array::from_fn::<_, 6, _>(|i| (block * 6 + i) as f32 / 193. - 0.5);
            input.process(&pcm);
            let mut stereo = [0.; 6];
            let mut mono = [0.; 3];
            let mut duplicate = [0.; 6];
            outputs[0].process(&mut stereo);
            outputs[1].process(&mut mono);
            outputs[2].process(&mut duplicate);
            assert_eq!(stereo.map(f32::to_bits), pcm.map(f32::to_bits));
            for i in 0..3 {
                let left = pcm[2 * i].to_bits();
                assert_eq!(mono[i].to_bits(), left);
                assert_eq!(duplicate[2 * i].to_bits(), left);
                assert_eq!(duplicate[2 * i + 1].to_bits(), left);
            }
        }
    }

    #[test]
    fn partial_write_counts_toward_stalled_sink_expiry() {
        for missing in [15, 16] {
            let (mut input, mut outputs) = streams(1);
            // Fill 14 of 16 frames, then lose the tail of the next write.
            input.process(&[0.5; 28]);
            input.process(&[0.5; 8]);
            input.process(&[0.5; 28][..2 * (missing - 2)]);
            let mut out = [1.; 8];
            outputs[0].process(&mut out);
            assert_eq!(out, [if missing == 16 { 0. } else { 0.5 }; 8]);
            if missing == 16 {
                input.process(&[-1.; 8]);
                outputs[0].process(&mut out);
                assert_eq!(out, [-0.25, -0.25, -0.5, -0.5, -0.75, -0.75, -1., -1.]);
            }
        }
    }

    #[test]
    fn accepted_pcm_breaks_a_stalled_sink_gap() {
        let (mut input, mut outputs) = streams(1);
        input.process(&[0.25; 32]);
        input.process(&[0.5; 30]); // 15 lost
        let mut out = [0.; 8];
        outputs[0].process(&mut out);
        assert_eq!(out, [0.25; 8]);
        input.process(&[0.75; 10]); // 4 accepted, 1 lost
        input.process(&[0.5; 28]); // new gap is still only 15
        let mut queued = [0.; 32];
        outputs[0].process(&mut queued);
        assert_eq!(queued[..24], [0.25; 24]);
        assert_eq!(queued[24..], [0.75; 8]);
    }

    #[test]
    fn overrun_recovery_is_local_to_slow_output() {
        let (mut input, mut outputs) = streams(2);
        let mut out = [0.; 8];
        for block in 1..=5 {
            let samples = [block as f32; 8];
            input.process(&samples);
            outputs[0].process(&mut out);
            assert_eq!(out, samples);
            if block == 2 {
                // One period of jitter still deliver the oldest block.
                outputs[1].process(&mut out);
                assert_eq!(out, [1.; 8]);
            }
        }
        input.process(&[6.; 8]); // slow ring already full
        outputs[1].process(&mut out);
        for (frame, pair) in out.as_chunks::<2>().0.iter().enumerate() {
            assert!((pair[0] - (2. + 0.4 * (frame + 1) as f32)).abs() < 1e-6);
            assert_eq!(pair[0], pair[1]);
        }
        outputs[1].process(&mut out);
        assert_eq!(out, [5.; 8]);
        outputs[0].process(&mut out);
        assert_eq!(out, [6.; 8]);
    }

    #[test]
    fn tiny_loopback_absorbs_one_late_callback_without_restarting() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.consumers[0].digital_loopback = true;
        output.consumers[0].priming = true;
        let mut out = [0.; 8];
        input.process(&[1.; 8]);
        output.process(&mut out);
        assert_eq!(out, [0.; 8]);
        input.process(&[2.; 8]);
        output.process(&mut out);
        assert_eq!(out, [1.; 8]);
        output.process(&mut out);
        assert_eq!(out, [2.; 8]);
        input.process(&[3.; 8]);
        output.process(&mut out);
        assert_eq!(out, [3.; 8]);
    }

    #[test]
    fn quiet_digital_loopback_keeps_nonzero_pcm() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        output.consumers[0].digital_loopback = true;
        let mut out = [0.; 8];
        input.process(&[0.; 8]);
        for i in 1..1152 {
            input.process(&[i as f32 * 1e-7; 8]);
            output.process(&mut out);
            assert_eq!(out, [(i - 1) as f32 * 1e-7; 8]);
        }
    }

    #[test]
    fn jitter_reserve_survives_a_second_late_callback_then_expires() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        let bank = MeterBank::empty();
        output.meters = StreamMeters::new(&bank, "test", 2, 2, false);
        let mut out = [0.; 8];
        input.process(&[0.; 8]);
        output.process(&mut out);
        output.process(&mut out);
        assert_eq!(bank.take_route_counts(), (0, 4, 0));
        input.process(&[0.; 8]);
        for _ in 0..1100 {
            input.process(&[0.; 8]);
            output.process(&mut out);
        }
        // The spare block covers this missed input callback.
        output.process(&mut out);
        assert_eq!(bank.take_route_counts(), (0, 0, 0));
        output.consumers[0].jitter_hold = 4;
        input.process(&[0.; 8]);
        for _ in 0..1025 {
            input.process(&[0.; 8]);
            output.process(&mut out);
        }
        assert_eq!(bank.take_route_counts(), (0, 0, 4));
    }

    #[test]
    fn persistent_surplus_is_removed_only_during_a_quiet_splice() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        let bank = MeterBank::empty();
        output.meters = StreamMeters::new(&bank, "test", 2, 2, false);
        let mut out = [0.; 8];
        input.process(&[0.; 8]);
        for _ in 0..1023 {
            input.process(&[0.; 8]);
            output.process(&mut out);
        }
        // A transient in just one channel of the new block prevents a cut.
        let mut transient = [0.; 8];
        transient[7] = 0.5;
        input.process(&transient);
        output.process(&mut out);
        assert_eq!(out, [0.; 8]);
        input.process(&[0.; 8]);
        output.process(&mut out);
        assert_eq!(out, transient);
        assert_eq!(bank.take_route_counts(), (0, 0, 0));
        input.process(&[0.; 8]);
        output.process(&mut out);
        assert_eq!(bank.take_route_counts(), (0, 0, 4));
        input.process(&transient);
        output.process(&mut out);
        assert_eq!(out, transient);
        assert_eq!(bank.take_route_counts(), (0, 0, 0));
    }

    #[test]
    fn recover_three_periods_across_ring_wrap() {
        let (mut input, mut outputs) = streams(1);
        let mut out = [0.; 8];
        for _ in 0..3 {
            input.process(&[0.; 8]);
            outputs[0].process(&mut out);
        }
        for sample in [0., 1., 2.] {
            input.process(&[sample; 8]);
        }
        outputs[0].process(&mut out);
        assert_eq!(out, [0.2, 0.2, 0.4, 0.4, 0.6, 0.6, 0.8, 0.8]);
        outputs[0].process(&mut out);
        assert_eq!(out, [2.; 8]);
    }

    #[test]
    fn steady_unequal_periods_keep_every_frame() {
        for (capture, playback) in [(6, 4), (4, 6), (5, 3), (3, 5)] {
            let (mut input, mut outputs) = streams(1);
            outputs[0].buffer_frames = playback;
            let mut written = 0;
            for read in (0..600).step_by(playback) {
                while written < read + playback {
                    let samples: Vec<_> = (written * 2..(written + capture) * 2)
                        .map(|i| i as f32)
                        .collect();
                    input.process(&samples);
                    written += capture;
                }
                let mut out = vec![0.; playback * 2];
                outputs[0].process(&mut out);
                assert!(
                    out.iter()
                        .copied()
                        .eq((read * 2..).take(playback * 2).map(|i| i as f32))
                );
            }
        }
    }

    #[test]
    fn disconnect_callbacks_trigger_one_refresh_without_restarting_on_xruns() {
        let bank = MeterBank::empty();
        stream_error(&bank, true, cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(!bank.take_invalidation());
        for input in [true, false] {
            stream_error(
                &bank,
                input,
                cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable),
            );
        }
        assert!(bank.take_invalidation());
        assert!(!bank.take_invalidation());
    }

    #[test]
    fn xruns_are_deferred_and_reported_once() {
        let bank = MeterBank::empty();
        for input in [true, false, true] {
            stream_error(&bank, input, cpal::Error::new(cpal::ErrorKind::Xrun));
        }
        assert_eq!(bank.take_xruns(), (2, 1));
        assert_eq!(bank.take_xruns(), (0, 0));
    }

    #[test]
    fn route_counters_use_frames_and_ignore_startup_silence() {
        let (mut input, mut outputs) = streams(1);
        let bank = MeterBank::empty();
        input.meters = StreamMeters::new(&bank, "input", 2, 2, true);
        outputs[0].meters = StreamMeters::new(&bank, "output", 2, 2, false);
        let mut out = [0.; 8];
        outputs[0].process(&mut out);
        for _ in 0..5 {
            input.process(&[1.; 8]);
        }
        outputs[0].process(&mut out);
        outputs[0].process(&mut out);
        input.process(&[1.; 2]);
        outputs[0].process(&mut out);
        let (dropped, starved, trimmed) = bank.take_route_counts();
        assert_eq!((dropped, starved, trimmed), (4, 3, 8));
    }

    #[test]
    fn incomplete_input_and_underrun_do_not_shift_channels() {
        let (mut input, mut outputs) = streams(1);
        input.process(&[1., 2., 3.]);
        input.process(&[4., 5.]);
        let mut out = [99.; 7];
        outputs[0].process(&mut out);
        assert_eq!(out, [1., 2., 4., 5., 0., 0., 0.]);
        outputs[0].process(&mut out);
        assert_eq!(out, [0.; 7]);
    }

    #[test]
    fn integer_scratch_chunks_are_not_device_periods() {
        let (mut input, mut outputs) = streams(1);
        let data = std::array::from_fn::<_, 28, _>(|i| i as i16 - 14);
        let mut scratch = [0.; 6];
        input.process_integer(&data, &mut scratch);
        assert_eq!(input.producers[0].input_frames.load(Ordering::Relaxed), 14);
        let mut out = [0i16; 28];
        outputs[0].process_integer(&mut out, &mut scratch);
        assert_eq!(out, data);
    }

    #[test]
    fn pcm_rounds_saturates_and_preserves_silence() {
        for x in u16::MIN..=u16::MAX {
            assert_eq!(u16::from_f32(x.to_f32()), x);
            assert_eq!(i16::from_f32((x as i16).to_f32()), x as i16);
        }
        assert_eq!(i16::from_f32(0.5 / 32768.), 1);
        assert_eq!(u16::from_f32(-0.5 / 32768.), 32767);
        assert_eq!(i16::from_f32(-2.), i16::MIN);
        assert_eq!(u16::from_f32(2.), u16::MAX);
        assert_eq!(u16::from_f32(f32::NAN), 32768);
        assert_eq!(i32::from_f32(-1.), i32::MIN);
        assert_eq!(i32::from_f32(1.), i32::MAX);
        assert_eq!(i32::from_f32(-0.5 / 2147483648.), -1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::{find_config_for, resolve_devices},
        validate::validate_config,
    };

    #[test]
    fn route_budget_counts_physical_width_and_rejects_overflow() {
        let mut budget = 64 * (4 * 8 + 2);
        assert_eq!(route_capacity(64, 8, 2, &mut budget).unwrap(), 2048);
        assert_eq!(budget, 0);
        assert!(route_capacity(1, 1, 1, &mut budget).is_err());
        let mut budget = AUDIO_SAMPLE_BUDGET;
        assert!(route_capacity(usize::MAX, 2, 1, &mut budget).is_err());
        assert!(route_capacity(65536, 1, 65535, &mut budget).is_err());
    }

    fn headset_plan() -> crate::validate::ValidatedConfig {
        validate_config(toml::from_str(r#"# Send only the headset microphone to Koe, then monitor its mono return in both ears.
[[routes]]
from = "Razer Kraken X USB"
from_channels = [1]
to = "Koe"
to_channels = [1]

[[routes]]
from = "Koe"
from_channels = [1, 1]
to = "Razer Kraken X USB"
to_channels = [1, 2]
nodes = [{id="trim",builtin="gain",gain_db=-12.0}]
"#).unwrap())
            .unwrap()
    }

    #[test]
    fn parallel_routes_claim_distinct_slots_in_source_order() {
        let plan = headset_plan();
        let route = &plan.routes[0];
        let old = [route.clone(), plan.routes[1].clone(), route.clone()];
        let mut claimed = [false; 3];
        let mut next = |dst: &[usize]| claim_route(&old, route, &[1, 2, 0], dst, &mut claimed);
        assert_eq!(next(&[]), None);
        assert_eq!(next(&[0, 2]), Some((2, 1, 1)));
        assert_eq!(next(&[0, 2]), Some((0, 2, 0)));
        assert_eq!(next(&[0, 2]), None);
    }

    #[test]
    fn gain_chain_fuses_before_callback_without_changing_channel_map() {
        use audiorouter_core::composite::Node;
        let mut plan = headset_plan();
        let r = &mut plan.routes[1];
        let original = RouteMixMeta::from(&*r);
        r.nodes = vec![Node::gain("a", -18.5), Node::gain("b", 6.5)];
        let fused = RouteMixMeta::from(&*r);
        assert_eq!(original.from_channels, fused.from_channels);
        assert_eq!(original.to_channels, fused.to_channels);
        assert!((fused.gain - original.gain).abs() < 1e-6);
        r.nodes = vec![Node::gain("a", 0.)];
        assert_eq!(RouteMixMeta::from(&*r).gain, 1.);
        r.mute = true;
        assert_eq!(RouteMixMeta::from(&*r).gain, 0.);
    }

    #[test]
    fn failed_staging_preserves_the_running_graph() {
        let plan = headset_plan();
        let resolved = ResolvedAudioDevices {
            devices: HashMap::new(),
            connect_warnings: vec!["original".into()],
            disabled_route_indices: (0..plan.routes.len()).collect(),
            unavailable_inputs: Default::default(),
            unavailable_outputs: Default::default(),
        };
        let mut engine = AudioEngine::new(plan, resolved, Default::default()).unwrap();
        let meters = engine.meter_bank.clone();
        let mut next = engine.plan.clone();
        engine
            .replace_streams(next.clone(), engine.resolved.clone())
            .unwrap();
        assert!(Arc::ptr_eq(&meters, &engine.meter_bank));
        next.config.engine.buffer_size = u32::MAX;
        let mut devices = engine.resolved.clone();
        devices.connect_warnings.clear();
        devices.disabled_route_indices.clear();
        for d in &next.devices {
            let settings = crate::devices::StreamSettings {
                config: cpal::SupportedStreamConfig::new(
                    2,
                    48000,
                    cpal::SupportedBufferSize::Unknown,
                    SampleFormat::F32,
                ),
                frames: 64,
            };
            devices.devices.insert(
                d.name.clone(),
                crate::devices::ResolvedDevice {
                    alias: d.name.clone(),
                    name: d.device.clone(),
                    input: None,
                    output: None,
                    input_config: Some(settings.clone()),
                    output_config: Some(settings),
                    max_input_channels: 2,
                    max_output_channels: 2,
                    preferred_input_channels: 2,
                    preferred_output_channels: 2,
                },
            );
        }
        let error = engine.replace_streams(next, devices).unwrap_err();
        assert!(error.message.contains("excessive audio buffer"));
        assert!(Arc::ptr_eq(&meters, &engine.meter_bank));
        assert_eq!(engine.resolved.connect_warnings, ["original"]);
        assert_ne!(engine.plan.config.engine.buffer_size, u32::MAX);
        assert!(matches!(engine.state(), EngineState::Running));
    }

    #[test]
    fn headset_monitor_has_independent_channel_requirements() {
        let plan = headset_plan();
        for (name, outputs) in [("Koe", 1), ("Razer Kraken X USB", 2)] {
            let role = plan.device_by_name(name).unwrap();
            assert!(role.needs_input && role.needs_output);
            assert_eq!(role.required_input_channels, 1);
            assert_eq!(role.required_output_channels, outputs);
        }
    }

    #[test]
    #[ignore = "requires a split Razer Kraken X USB and Koe on macOS"]
    fn split_headset_formats() {
        let plan = headset_plan();
        let resolved = resolve_devices(&plan).unwrap();
        assert_eq!(resolved.active_route_count(&plan), 2);
        assert_eq!(resolved.buffer_label(), "15");
        let headset = &resolved.devices["Razer Kraken X USB"];
        let input = headset.input.as_ref().unwrap();
        let output = headset.output.as_ref().unwrap();
        assert_ne!(input.id().unwrap(), output.id().unwrap());
        // Reproduce the previous input.or(output) selection without playing audio.
        let old =
            find_config_for(input, false, 48000, 2, plan.config.engine.buffer_size).unwrap_err();
        println!("Mic used for playback: {old}");
        for dev in resolved.devices.values() {
            for (device, is_input, channels) in [
                (dev.input.as_ref().unwrap(), true, dev.max_input_channels),
                (dev.output.as_ref().unwrap(), false, dev.max_output_channels),
            ] {
                let config = find_config_for(
                    device,
                    is_input,
                    48000,
                    channels.into(),
                    plan.config.engine.buffer_size,
                )
                .unwrap();
                println!(
                    "{} input={is_input} {} Hz {} ch",
                    device.id().unwrap(),
                    config.sample_rate(),
                    config.channels()
                );
                assert_eq!(config.channels(), channels);
            }
        }
    }
}
