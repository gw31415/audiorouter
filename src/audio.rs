//! Audio engine: stream startup/shutdown, ring buffers, real-time mixing.
//!
//! Uses one SPSC ring buffer per route (SPEC.md §8.3, option 1) to support
//! fan-out (one input feeding multiple outputs). The input callback for device
//! `D` writes its full physical interleaved frames into every route buffer
//! where `D` is `from`. The output callback for device `O` reads from every
//! route buffer where `O` is `to`.
//!
//! Hot-reload: when the config file changes on disk, the engine tears down
//! all streams and rebuilds them from the new plan — no process
//! restart, no TUI disruption.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, InputCallbackInfo, OutputCallbackInfo, SampleFormat, Stream, StreamConfig};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};

use crate::error::AppError;
use crate::meter::MeterBank;
use crate::mixer::{db_to_linear, hard_limit_buffer, mix_route_interleaved};
use crate::validate::ValidatedConfig;

#[cfg(target_os = "macos")]
#[path = "inline_monitor.rs"]
mod inline_monitor;

// ─── AudioEngine ───────────────────────────────────────────────────────────

/// The audio engine owns all streams and ring buffers for a single plan.
///
/// When the config file changes, call [`AudioEngine::reload`] to swap in a
/// new plan without restarting the process.
pub struct AudioEngine {
    plan: ValidatedConfig,
    resolved: crate::devices::ResolvedAudioDevices,
    config_path: PathBuf,
    #[cfg(target_os = "macos")]
    monitors: Vec<crate::direct_monitor::Monitor>,
    #[cfg(target_os = "macos")]
    inline: Vec<inline_monitor::Control>,
    input_streams: Option<Vec<Stream>>,
    output_streams: Option<Vec<Stream>>,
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

impl AudioEngine {
    /// Create a new engine and open all streams immediately.
    ///
    /// # Errors
    ///
    /// Returns `AppError` (Runtime) on fatal audio/stream errors.
    pub fn new(
        plan: ValidatedConfig,
        resolved: crate::devices::ResolvedAudioDevices,
        config_path: &Path,
    ) -> Result<Self, crate::error::AppError> {
        let meter_bank = Arc::new(MeterBank::for_plan(&plan, &resolved));
        let running = Arc::new(AtomicBool::new(true));
        let fatal_error = Arc::new(AtomicBool::new(false));

        let mut engine = Self {
            plan,
            resolved,
            config_path: config_path.to_path_buf(),
            #[cfg(target_os = "macos")]
            monitors: Vec::new(),
            #[cfg(target_os = "macos")]
            inline: Vec::new(),
            input_streams: None,
            output_streams: None,
            meter_bank,
            running,
            fatal_error,
        };

        engine.open_all_streams()?;
        Ok(engine)
    }

    /// Shared handle to the meter bank (for TUI reads).
    pub fn meter_bank(&self) -> &Arc<MeterBank> {
        &self.meter_bank
    }

    /// Current validated plan.
    pub fn plan(&self) -> &ValidatedConfig {
        &self.plan
    }

    /// Current device resolution, including runtime-disabled routes.
    pub fn resolved(&self) -> &crate::devices::ResolvedAudioDevices {
        &self.resolved
    }

    /// Signal the engine to stop.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn config_path(&self) -> &std::path::Path {
        &self.config_path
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
        warnings.extend(self.resolved.connect_warnings.iter().cloned());
        crate::RuntimeSnapshot {
            state,
            disabled_route_indices: disabled,
            unavailable_inputs,
            unavailable_outputs,
            warnings,
        }
    }

    /// Hot-reload: re-read config, re-validate, re-resolve devices, and
    /// rebuild streams — all without restarting the process.
    ///
    /// Validate before interrupting audio. If the replacement cannot open,
    /// reopen the previous streams using the last working settings.
    ///
    /// # Errors
    ///
    /// Returns `AppError` if the new config fails validation or device
    /// resolution, or its streams fail to open. If recovery also fails,
    /// the engine enters the fatal error state.
    pub fn reload(&mut self) -> Result<(), crate::error::AppError> {
        // Read and validate the new config.
        let config = crate::config::read_config(&self.config_path)
            .map_err(|e| crate::error::AppError::config(format!("{e}")))?;
        let new_plan = crate::validate::validate_config(config).map_err(|errors| {
            crate::error::AppError::config(format!(
                "config validation failed:\n{}",
                errors.join("\n")
            ))
        })?;
        let new_resolved = crate::devices::resolve_devices(&new_plan)?;
        self.replace_streams(new_plan, new_resolved, Self::open_all_streams)
    }

    fn replace_streams(
        &mut self,
        plan: ValidatedConfig,
        resolved: crate::devices::ResolvedAudioDevices,
        mut open: impl FnMut(&mut Self) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        let meters = Arc::new(MeterBank::for_plan(&plan, &resolved));
        self.teardown_streams();
        let previous_plan = std::mem::replace(&mut self.plan, plan);
        let previous_devices = std::mem::replace(&mut self.resolved, resolved);
        let previous_meters = std::mem::replace(&mut self.meter_bank, meters);

        // Late callbacks from discarded streams must not poison a new generation.
        self.fatal_error = Arc::new(AtomicBool::new(false));
        let Err(mut error) = open(self) else {
            return Ok(());
        };

        self.plan = previous_plan;
        self.resolved = previous_devices;
        self.meter_bank = previous_meters;
        self.fatal_error = Arc::new(AtomicBool::new(false));
        if let Err(rollback) = open(self) {
            self.fatal_error.store(true, Ordering::SeqCst);
            return Err(AppError::runtime(format!(
                "{error}. Failed to restore previous streams: {rollback}"
            )));
        }
        error.message.push_str(". Previous streams restored");
        Err(error)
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
        let new_resolved = crate::devices::resolve_devices(&self.plan)?;
        let events = self.resolved.connectivity_events(&new_resolved, &self.plan);
        if !invalidated && self.resolved.same_streams(&new_resolved) {
            self.resolved.unavailable_inputs = new_resolved.unavailable_inputs;
            self.resolved.unavailable_outputs = new_resolved.unavailable_outputs;
            self.resolved.connect_warnings = new_resolved.connect_warnings;
            return Ok(events);
        }

        self.replace_streams(self.plan.clone(), new_resolved, Self::open_all_streams)?;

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
        self.output_streams.take();
        self.input_streams.take();
    }

    /// Open all input and output streams for the current plan.
    fn open_all_streams(&mut self) -> Result<(), AppError> {
        while let Err(failure) = self.try_open_streams() {
            let Some((alias, input, reported)) = failure.retry else {
                return Err(failure.error);
            };
            if !self
                .resolved
                .retry_period(&self.plan, &alias, input, reported)
            {
                return Err(failure.error);
            }
            tracing::debug!(%alias, reason = %failure.error, "retrying with a larger audio buffer");
            // Drop all failed callback state, including meter writer claims.
            self.meter_bank = Arc::new(MeterBank::for_plan(&self.plan, &self.resolved));
        }
        Ok(())
    }

    fn try_open_streams(&mut self) -> Result<(), OpenFailure> {
        let sample_rate = self.plan.config.engine.sample_rate;

        // Use the engine rate for meter spectrum analysis.
        for (_, meter) in &self.meter_bank.meters {
            meter.set_sample_rate(sample_rate);
        }

        // ─── Pre-split all per-route ring buffers ───────────────────────
        let mut route_producers = HashMap::new();
        let mut route_consumers = HashMap::new();
        let requested = self.plan.config.engine.buffer_size;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut remaining_samples = AUDIO_SAMPLE_BUDGET;

        for (i, route) in self.plan.routes.iter().enumerate() {
            if !self.resolved.route_enabled(i) {
                continue;
            }
            let input = self.resolved.devices[&route.from]
                .input_config
                .as_ref()
                .unwrap();
            let output = self.resolved.devices[&route.to]
                .output_config
                .as_ref()
                .unwrap();
            let channels = usize::from(input.config.channels());
            let period = requested.max(input.frames).max(output.frames);
            let capacity = route_capacity(
                period as usize,
                channels,
                usize::from(output.config.channels()),
                &mut remaining_samples,
            )?;
            let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
            let input_frames = Arc::new(AtomicUsize::new(0));
            route_producers.insert(
                i,
                RouteProducer {
                    producer,
                    input_frames: input_frames.clone(),
                },
            );
            route_consumers.insert(
                i,
                ConsumerEntry {
                    consumer,
                    channels,
                    input_frames,
                    surplus_blocks: 0,
                },
            );
        }

        #[cfg(target_os = "macos")]
        let mut inline =
            inline_monitor::Plan::discover(&self.plan, &self.resolved, &mut remaining_samples);

        // ─── Open input streams ─────────────────────────────────────────
        for resolved_dev in self.resolved.devices.values() {
            let Some(device) = &resolved_dev.input else {
                continue;
            };
            let alias = resolved_dev.alias.as_str();

            let route_indices: Vec<usize> = self
                .plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| self.resolved.route_enabled(*i) && r.from == alias)
                .map(|(i, _)| i)
                .collect();

            if route_indices.is_empty() {
                continue;
            }

            let settings = resolved_dev.input_config.as_ref().unwrap();
            let buffer_frames = settings.frames;
            let stream_config = settings.stream_config();
            let sample_format = settings.config.sample_format();

            let mut producers: Vec<RouteProducer> = Vec::new();
            for &ri in &route_indices {
                let prod = route_producers.remove(&ri).unwrap();
                producers.push(prod);
            }

            let stream = build_input_stream(
                device,
                stream_config,
                sample_format,
                producers,
                #[cfg(target_os = "macos")]
                inline.taps.remove(alias).unwrap_or_default(),
                alias.to_string(),
                resolved_dev.preferred_input_channels as usize,
                self.meter_bank.clone(),
                buffer_frames as usize,
            )
            .map_err(|e| OpenFailure::stream(alias, true, buffer_frames, e))?;

            inputs.push((alias, stream, buffer_frames));
        }

        // ─── Open output streams ────────────────────────────────────────
        for resolved_dev in self.resolved.devices.values() {
            let Some(device) = &resolved_dev.output else {
                continue;
            };
            let alias = resolved_dev.alias.as_str();

            let route_indices: Vec<usize> = self
                .plan
                .routes
                .iter()
                .enumerate()
                .filter(|(i, r)| self.resolved.route_enabled(*i) && r.to == alias)
                .map(|(i, _)| i)
                .collect();

            if route_indices.is_empty() {
                continue;
            }

            let settings = resolved_dev.output_config.as_ref().unwrap();
            let buffer_frames = settings.frames;
            let stream_config = settings.stream_config();
            let sample_format = settings.config.sample_format();
            let out_channels = usize::from(stream_config.channels);

            let mut consumers: Vec<ConsumerEntry> = Vec::new();
            #[cfg(target_os = "macos")]
            let mut alternates = Vec::new();
            let mut route_meta: Vec<RouteMixMeta> = Vec::new();
            for &ri in &route_indices {
                #[cfg(target_os = "macos")]
                if let Some(mut switch) = inline.returns.remove(&ri) {
                    switch.index = consumers.len();
                    alternates.push(switch);
                }
                consumers.push(route_consumers.remove(&ri).unwrap());
                route_meta.push(RouteMixMeta::from(&self.plan.routes[ri]));
            }

            let limiter = self
                .plan
                .device_by_name(alias)
                .map(|d| d.limiter)
                .unwrap_or(false);

            let stream = build_output_stream(
                device,
                stream_config,
                sample_format,
                out_channels,
                consumers,
                #[cfg(target_os = "macos")]
                alternates,
                route_meta,
                limiter,
                alias.to_string(),
                resolved_dev.preferred_output_channels as usize,
                self.meter_bank.clone(),
                buffer_frames as usize,
            )
            .map_err(|e| OpenFailure::stream(alias, false, buffer_frames, e))?;

            outputs.push((alias, stream, buffer_frames));
        }

        // CoreAudio applies frame sizes device-wide. Check after building both
        // directions, then start sinks before sources so setup time never queues audio.
        let mut actual_sizes = Vec::new();
        for (input, streams) in [(false, &outputs), (true, &inputs)] {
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
        for (direction, streams) in [("output", &outputs), ("input", &inputs)] {
            for (alias, stream, _) in streams {
                stream.play().map_err(|e| {
                    AppError::runtime(format!(
                        "failed to start {direction} stream for {alias}: {e}"
                    ))
                })?;
            }
        }
        self.output_streams = Some(outputs.into_iter().map(|(_, stream, _)| stream).collect());
        self.input_streams = Some(inputs.into_iter().map(|(_, stream, _)| stream).collect());
        for (alias, input, requested, actual) in actual_sizes {
            let device = self.resolved.devices.get_mut(&alias).unwrap();
            let settings = if input {
                &mut device.input_config
            } else {
                &mut device.output_config
            };
            settings.as_mut().unwrap().frames = actual;
            let message = format!("{alias}: requested {requested} frames, device reports {actual}");
            tracing::warn!("{message}");
            self.resolved.connect_warnings.push(message);
        }
        #[cfg(target_os = "macos")]
        {
            self.inline = inline.controls;
            self.monitors = crate::direct_monitor::Monitor::open(&self.plan, &self.resolved);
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
    from_channels: Vec<usize>,
    to_channels: Vec<usize>,
    gain: f32,
}

impl From<&crate::validate::ValidatedRoute> for RouteMixMeta {
    fn from(route: &crate::validate::ValidatedRoute) -> Self {
        Self {
            from_channels: route.from_channels.clone(),
            to_channels: route.to_channels.clone(),
            gain: if route.mute {
                0.0
            } else {
                db_to_linear(route.gain_db)
            },
        }
    }
}

/// Consumer side of a per-route ring buffer.
struct ConsumerEntry {
    consumer: HeapCons<f32>,
    input_frames: Arc<AtomicUsize>,
    channels: usize,
    surplus_blocks: u16,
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
    producer: HeapProd<f32>,
    input_frames: Arc<AtomicUsize>,
}

impl RouteProducer {
    fn period(&self, frames: usize) {
        // Preserve full device periods across integer conversion chunks.
        let previous = self.input_frames.load(Ordering::Relaxed);
        if frames > previous || (frames < previous && self.producer.is_empty()) {
            self.input_frames.store(frames, Ordering::Relaxed);
        }
    }
}

struct InputState {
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
        for route in &mut self.producers {
            // Ring capacity, writes and reads are always multiples of channels.
            // A slow output can fill its own ring without blocking its siblings.
            let written = route.producer.push_slice(samples);
            if written < samples.len() {
                self.meters
                    .dropped((samples.len() - written) / self.channels);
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

#[allow(clippy::too_many_arguments)]
fn build_input_stream(
    device: &Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    producers: Vec<RouteProducer>,
    #[cfg(target_os = "macos")] taps: Vec<inline_monitor::Tap>,
    device_alias: String,
    preferred_channels: usize,
    meter_bank: Arc<MeterBank>,
    buffer_frames: usize,
) -> Result<Stream, cpal::Error> {
    let channels = config.channels as usize;
    let mut state = InputState {
        #[cfg(target_os = "macos")]
        taps,
        producers,
        channels,
        meters: StreamMeters::new(&meter_bank, &device_alias, channels, preferred_channels),
    };
    let err_fn = move |err| stream_error(&meter_bank, true, err);
    macro_rules! integer_stream {
        ($ty:ty) => {{
            let mut scratch = vec![0.; buffer_frames * channels];
            device.build_input_stream(
                config,
                move |data: &[$ty], _: &InputCallbackInfo| {
                    state.process_integer(data, &mut scratch)
                },
                err_fn,
                None,
            )
        }};
    }
    match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _: &InputCallbackInfo| state.process(data),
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
    limiter: bool,
    buffer_frames: usize,
}

impl ConsumerEntry {
    // One late callback can leave an extra period queued indefinitely. Only
    // reclaim it after sustained surplus and at a quiet splice on every channel.
    // At 15 frames / 48 kHz, observe 320 ms of callbacks before intervening.
    fn quiet_surplus(&mut self, frames: usize, steady: bool) -> bool {
        if !steady {
            self.surplus_blocks = 0;
            return false;
        }
        self.surplus_blocks = self.surplus_blocks.saturating_add(1);
        if self.surplus_blocks < 1024 {
            return false;
        }
        let (a, b) = self.consumer.as_slices();
        let quiet = a
            .iter()
            .chain(b)
            .take(2 * frames * self.channels)
            .all(|x| x.abs() <= 0.001);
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
    fn begin_block(&mut self, frames: usize) {
        self.meters.output_callback(frames);
        #[cfg(target_os = "macos")]
        for alt in &mut self.alternates {
            alt.select(&mut self.consumers[alt.index], frames);
        }
        for route in &mut self.consumers {
            let queued = route.consumer.occupied_len() / route.channels;
            // Allow one jitter period, plus a partial burst for unequal periods.
            let input = route.input_frames.load(Ordering::Relaxed);
            let period = self.buffer_frames.max(frames).max(input);
            let reserve = frames + period;
            let tolerance = if input == frames && frames == period {
                0
            } else {
                period
            };
            if route.quiet_surplus(frames, tolerance == 0 && queued == reserve) {
                route.recover(frames, frames);
                self.meters.trimmed(frames);
            } else if queued > reserve + tolerance {
                route.recover(queued - reserve, frames);
                self.meters.trimmed(queued - reserve);
            }
        }
    }

    fn mix(&mut self, data: &mut [f32]) {
        data.fill(0.);
        for (route, meta) in self.consumers.iter_mut().zip(&self.routes) {
            let (first, second) = route.consumer.as_slices();
            let mut dst = &mut *data;
            for src in [first, second] {
                let frames = (src.len() / route.channels).min(dst.len() / self.channels);
                if frames == 0 {
                    break;
                }
                let (out, rest) = dst.split_at_mut(frames * self.channels);
                mix_route_interleaved(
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
            let remaining = dst.len();
            // An output may start before its source has delivered any audio.
            if remaining >= self.channels && route.input_frames.load(Ordering::Relaxed) != 0 {
                self.meters.starved(remaining / self.channels);
            }
            route
                .consumer
                .skip((data.len() - remaining) / self.channels * route.channels);
        }
        if self.limiter {
            hard_limit_buffer(data);
        }
        self.meters.update(data);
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
    }
}

#[allow(clippy::too_many_arguments)]
fn build_output_stream(
    device: &Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    out_channels: usize,
    consumers: Vec<ConsumerEntry>,
    #[cfg(target_os = "macos")] alternates: Vec<inline_monitor::Alternate>,
    route_meta: Vec<RouteMixMeta>,
    limiter: bool,
    device_alias: String,
    preferred_channels: usize,
    meter_bank: Arc<MeterBank>,
    buffer_frames: usize,
) -> Result<Stream, cpal::Error> {
    let mut state = OutputState {
        #[cfg(target_os = "macos")]
        alternates,
        consumers,
        routes: route_meta,
        channels: out_channels,
        limiter,
        buffer_frames,
        meters: StreamMeters::new(&meter_bank, &device_alias, out_channels, preferred_channels),
    };
    let err_fn = move |err| stream_error(&meter_bank, false, err);
    macro_rules! integer_stream {
        ($ty:ty) => {{
            let mut scratch = vec![0.; buffer_frames * out_channels];
            device.build_output_stream(
                config,
                move |data: &mut [$ty], _: &OutputCallbackInfo| {
                    state.process_integer(data, &mut scratch)
                },
                err_fn,
                None,
            )
        }};
    }
    match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _: &OutputCallbackInfo| state.process(data),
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
    use super::*;

    fn streams(count: usize) -> (InputState, Vec<OutputState>) {
        let meters = || StreamMeters::new(&MeterBank::empty(), "test", 2, 2);
        let mut input = InputState {
            #[cfg(target_os = "macos")]
            taps: Vec::new(),
            producers: vec![],
            channels: 2,
            meters: meters(),
        };
        let outputs = (0..count)
            .map(|_| {
                let (producer, consumer) = HeapRb::new(32).split();
                let input_frames = Arc::new(AtomicUsize::new(0));
                input.producers.push(RouteProducer {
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
                    }],
                    routes: vec![RouteMixMeta {
                        from_channels: vec![1, 2],
                        to_channels: vec![1, 2],
                        gain: 1.,
                    }],
                    channels: 2,
                    meters: meters(),
                    limiter: false,
                    buffer_frames: 4,
                }
            })
            .collect();
        (input, outputs)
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
    fn persistent_surplus_is_removed_only_during_a_quiet_splice() {
        let (mut input, mut outputs) = streams(1);
        let output = &mut outputs[0];
        let bank = MeterBank::empty();
        output.meters = StreamMeters::new(&bank, "test", 2, 2);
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
        input.meters = StreamMeters::new(&bank, "input", 2, 2);
        outputs[0].meters = StreamMeters::new(&bank, "output", 2, 2);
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
        validate_config(toml::from_str(include_str!("../examples/kraken-koe.toml")).unwrap())
            .unwrap()
    }

    #[test]
    fn replacement_failure_restores_state_or_reports_fatal_rollback_failure() {
        for recover in [true, false] {
            let plan = headset_plan();
            let resolved = crate::devices::ResolvedAudioDevices {
                devices: HashMap::new(),
                connect_warnings: vec!["original".into()],
                disabled_route_indices: (0..plan.routes.len()).collect(),
                unavailable_inputs: Default::default(),
                unavailable_outputs: Default::default(),
            };
            let mut engine = AudioEngine::new(plan, resolved, Path::new("unused")).unwrap();
            let meters = engine.meter_bank.clone();
            let old_frames = engine.plan.config.engine.buffer_size;
            let mut next = engine.plan.clone();
            next.config.engine.buffer_size = old_frames * 2;
            let mut devices = engine.resolved.clone();
            devices.connect_warnings.clear();
            let mut attempts = 0;
            let error = engine
                .replace_streams(next, devices, |engine| {
                    attempts += 1;
                    if attempts == 1 {
                        assert_eq!(engine.plan.config.engine.buffer_size, old_frames * 2);
                        engine.fatal_error.store(true, Ordering::SeqCst);
                        return Err(AppError::runtime("replacement failed"));
                    }
                    assert_eq!(engine.plan.config.engine.buffer_size, old_frames);
                    assert_eq!(engine.resolved.connect_warnings, ["original"]);
                    assert!(Arc::ptr_eq(&engine.meter_bank, &meters));
                    if recover {
                        engine.open_all_streams()
                    } else {
                        Err(AppError::runtime("device disconnected"))
                    }
                })
                .unwrap_err();
            assert_eq!(attempts, 2);
            assert!(error.message.contains("replacement failed"));
            if recover {
                assert!(matches!(engine.state(), EngineState::Running));
                assert!(engine.input_streams.is_some() && engine.output_streams.is_some());
                assert!(error.message.contains("restored"));
            } else {
                assert!(matches!(engine.state(), EngineState::FatalError));
                assert!(error.message.contains("device disconnected"));
            }
        }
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
