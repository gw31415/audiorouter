//! Real-time audio level metering and waveform history.
//!
//! All structures here use atomic operations and lock-free ring buffers so
//! they are safe to update from inside the real-time audio callback without
//! any allocation or blocking. The TUI thread reads snapshots periodically.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// Number of samples to retain for the waveform scroll-back display.
const WAVEFORM_LEN: usize = 120;

/// Number of logarithmic frequency bands for the spectrum display.
pub const NUM_BANDS: usize = 16;

/// Centre frequencies (Hz) for each band — covering ~60 Hz to ~16 kHz.
pub const BAND_FREQS: [f32; NUM_BANDS] = [
    60.0, 80.0, 120.0, 170.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0, 2000.0, 3000.0, 4000.0,
    6000.0, 9000.0, 13000.0,
];

/// Each stream owns its own history, even for a full-duplex device alias.
/// Slots are allocated only during stream setup, never on the callback.
pub struct ChannelMeter {
    slots: [std::sync::OnceLock<History>; 2],
    sample_rate: AtomicUsize,
}

impl ChannelMeter {
    fn new() -> Self {
        Self {
            slots: Default::default(),
            sample_rate: AtomicUsize::new(48000),
        }
    }

    pub fn set_sample_rate(&self, sr: u32) {
        self.sample_rate.store(sr as usize, Ordering::Relaxed);
    }

    fn claim(self: &Arc<Self>, spectrum: bool) -> Option<Writer> {
        for (index, slot) in self.slots.iter().enumerate() {
            let history = slot.get_or_init(|| History::new(spectrum));
            if !history.busy.swap(true, Ordering::Acquire) {
                history.end.store(0, Ordering::Relaxed);
                history.cursor.store(0, Ordering::Relaxed);
                history.complete.store(0, Ordering::Relaxed);
                history.last_seen.store(0, Ordering::Relaxed);
                history.peak.store(0, Ordering::Relaxed);
                history.rms.store(0, Ordering::Relaxed);
                return Some(Writer {
                    meter: self.clone(),
                    index,
                });
            }
        }
        None
    }

    fn histories(&self) -> impl Iterator<Item = &History> {
        self.slots.iter().filter_map(|slot| slot.get())
    }

    fn active(&self, level: impl Fn(&History) -> usize) -> Option<&History> {
        self.histories()
            .filter(|h| h.busy.load(Ordering::Relaxed))
            // Prefer a direction still delivering audio if its peer has stalled.
            .map(|h| {
                let cursor = h.cursor.load(Ordering::Acquire);
                let fresh = h.last_seen.swap(cursor, Ordering::Relaxed) != cursor;
                ((fresh, level(h)), h)
            })
            .max_by_key(|(key, _)| *key)
            .map(|(_, h)| h)
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> MeterSnapshot {
        self.read(true)
    }
    pub fn read(&self, detail: bool) -> MeterSnapshot {
        let mut snap = MeterSnapshot::default();
        for h in self.histories() {
            snap.clipped |= h.clipped.load(Ordering::Relaxed);
            snap.peak_hold = snap
                .peak_hold
                .max(fixed_to_lin(h.peak_hold.load(Ordering::Relaxed)));
        }
        if let Some(h) = self.active(|h| h.rms.load(Ordering::Relaxed)) {
            snap.peak = h.peak();
            snap.rms = fixed_to_lin(h.rms.load(Ordering::Relaxed));
            if !detail {
                return snap;
            }
            let end = h.cursor.load(Ordering::Acquire);
            snap.waveform = (end.saturating_sub(WAVEFORM_LEN)..end)
                .map(|i| fixed_to_lin(h.waveform[i % WAVEFORM_LEN].load(Ordering::Relaxed)))
                .collect();
            if let Some(buffer) = &h.samples {
                snap.bands = spectrum(
                    buffer,
                    h.end.load(Ordering::Acquire),
                    self.sample_rate.load(Ordering::Relaxed),
                );
            }
        }
        snap
    }

    fn reset_peak(&self) {
        for h in self.histories() {
            h.peak_hold.store(0, Ordering::Relaxed);
            h.clipped.store(false, Ordering::Relaxed);
        }
    }
}

const SCALE: usize = 1_000_000;
const WINDOW: usize = 2048;
const RING: usize = WINDOW * 2;

#[derive(Default)]
struct History {
    busy: AtomicBool,
    rms: AtomicUsize,
    peak: AtomicUsize,
    peak_hold: AtomicUsize,
    clipped: AtomicBool,
    cursor: AtomicUsize,
    last_seen: AtomicUsize,
    complete: AtomicUsize,
    waveform: Vec<AtomicUsize>,
    end: AtomicUsize,
    samples: Option<Vec<AtomicU32>>,
}

impl History {
    fn new(spectrum: bool) -> Self {
        Self {
            waveform: (0..WAVEFORM_LEN).map(|_| AtomicUsize::new(0)).collect(),
            samples: spectrum.then(|| (0..RING).map(|_| AtomicU32::new(0)).collect()),
            ..Default::default()
        }
    }

    fn peak(&self) -> f32 {
        if self.busy.load(Ordering::Relaxed) {
            fixed_to_lin(self.peak.load(Ordering::Relaxed))
        } else {
            0.
        }
    }

    fn record<const CAPTURE: bool>(&self, samples: impl Iterator<Item = f32>, frames: usize) {
        let mut peak = 0f32;
        let mut energy = 0f32;
        let mut end = self.end.load(Ordering::Relaxed);
        for s in samples {
            peak = peak.max(s.abs());
            energy += s * s;
            if CAPTURE {
                self.samples.as_ref().unwrap()[end % RING].store(s.to_bits(), Ordering::Relaxed);
                end = end.wrapping_add(1);
            }
        }
        if CAPTURE {
            self.end.store(end, Ordering::Release);
        }
        self.rms.store(
            lin_to_fixed((energy / frames as f32).sqrt()),
            Ordering::Relaxed,
        );
        if peak > 1. {
            self.clipped.store(true, Ordering::Relaxed);
        }
        let fixed = lin_to_fixed(peak);
        self.peak.store(fixed, Ordering::Relaxed);
        if fixed > self.peak_hold.load(Ordering::Relaxed) {
            self.peak_hold.store(fixed, Ordering::Relaxed);
        }
        let cursor = self.cursor.load(Ordering::Relaxed);
        self.waveform[cursor % WAVEFORM_LEN].store(fixed, Ordering::Relaxed);
        self.cursor.store(cursor.wrapping_add(1), Ordering::Release);
    }
}

struct Writer {
    meter: Arc<ChannelMeter>,
    index: usize,
}

impl Writer {
    fn history(&self) -> &History {
        self.meter.slots[self.index].get().unwrap()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.history().busy.store(false, Ordering::Release);
    }
}

// Keep input and output writers on separate cache lines.
#[derive(Default)]
#[repr(align(128))]
struct CallbackStats {
    count: AtomicUsize,
    last_frames: AtomicUsize,
}

impl CallbackStats {
    fn record(&self, frames: usize) {
        self.last_frames.store(frames, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> (usize, usize) {
        (
            self.count.swap(0, Ordering::Relaxed),
            self.last_frames.load(Ordering::Relaxed),
        )
    }
}

/// Interval totals across streams. Count frames per route, independently of
/// channel count. Keep diagnostics separate from the read-mostly TUI flag.
#[derive(Default)]
struct RouteCounters {
    invalidated: AtomicBool,
    input: CallbackStats,
    output: CallbackStats,
    input_xruns: AtomicUsize,
    output_xruns: AtomicUsize,
    dropped: AtomicUsize,
    starved: AtomicUsize,
    trimmed: AtomicUsize,
}

#[inline]
fn count(counter: &AtomicUsize, frames: usize) {
    if frames != 0 {
        counter.fetch_add(frames, Ordering::Relaxed);
    }
}

pub struct StreamMeters {
    trace_callbacks: bool,
    enabled: Arc<AtomicBool>,
    counters: Arc<RouteCounters>,
    channels: usize,
    preferred: usize,
    routed: Vec<(usize, Writer)>,
    mono: Option<Writer>,
}

impl StreamMeters {
    pub fn silent(bank: &MeterBank, channels: usize) -> Self {
        Self {
            channels,
            ..Self::new(bank, "", 0, 0, false)
        }
    }
    pub fn new(
        bank: &MeterBank,
        alias: &str,
        channels: usize,
        preferred: usize,
        input: bool,
    ) -> Self {
        let routed = (0..channels)
            .filter_map(|i| Some((i, bank.get(alias, i + 1, input)?.claim(false)?)))
            .collect();
        let preferred = preferred.min(channels);
        let mono = if preferred > 0 {
            bank.get(alias, 0, input).and_then(|m| m.claim(true))
        } else {
            None
        };
        Self {
            trace_callbacks: tracing::enabled!(tracing::Level::TRACE),
            enabled: bank.enabled.clone(),
            counters: bank.counters.clone(),
            channels,
            preferred,
            routed,
            mono,
        }
    }

    #[inline]
    pub fn input_callback(&self, frames: usize) {
        if self.trace_callbacks {
            self.counters.input.record(frames);
        }
    }

    #[inline]
    pub fn output_callback(&self, frames: usize) {
        if self.trace_callbacks {
            self.counters.output.record(frames);
        }
    }

    #[inline]
    pub fn dropped(&self, frames: usize) {
        count(&self.counters.dropped, frames);
    }

    #[inline]
    pub fn starved(&self, frames: usize) {
        count(&self.counters.starved, frames);
    }

    #[inline]
    pub fn trimmed(&self, frames: usize) {
        count(&self.counters.trimmed, frames);
    }

    pub fn update(&mut self, data: &[f32]) {
        self.update_block(data, true);
    }
    pub fn update_block(&mut self, data: &[f32], complete: bool) {
        if !self.enabled.load(Ordering::Relaxed) || self.channels == 0 || data.len() < self.channels
        {
            return;
        }
        let frames = data.chunks_exact(self.channels);
        for (index, writer) in &self.routed {
            writer
                .history()
                .record::<false>(frames.clone().map(|frame| frame[*index]), frames.len());
        }
        if let Some(writer) = &self.mono {
            let gain = 1. / self.preferred as f32;
            let count = frames.len();
            writer.history().record::<true>(
                frames.map(|frame| frame[..self.preferred].iter().sum::<f32>() * gain),
                count,
            );
            // Only metered callbacks publish progress. A complete sink block
            // means every incoming route supplied all requested frames.
            let history = writer.history();
            history.complete.store(
                if complete {
                    history.cursor.load(Ordering::Relaxed)
                } else {
                    0
                },
                Ordering::Release,
            );
        }
    }
}

// Read a trailing window with an extra window of slack for concurrent writes.
// Hann coherent gain normalizes full-scale sine amplitude independently of block size.
fn spectrum(buffer: &[AtomicU32], end: usize, sr: usize) -> [f32; NUM_BANDS] {
    let mut bands = [0.; NUM_BANDS];
    let n = WINDOW.min(end);
    if n < 8 {
        return bands;
    }
    let mut signal = [0.; WINDOW];
    for (i, s) in signal[..n].iter_mut().enumerate() {
        let sample = f32::from_bits(buffer[(end - n + i) % RING].load(Ordering::Relaxed));
        *s = sample as f64 * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos());
    }
    for (band, freq) in bands.iter_mut().zip(BAND_FREQS) {
        if freq * 2. >= sr as f32 {
            break;
        }
        let coeff = 2. * (std::f64::consts::TAU * freq as f64 / sr as f64).cos();
        let (mut a, mut b) = (0., 0.);
        for &s in &signal[..n] {
            (a, b) = (s + coeff * a - b, a);
        }
        let power = (a * a + b * b - coeff * a * b).max(0.) * 16. / (n * n) as f64;
        *band = (1. + power.log10() / 6.).clamp(0., 1.) as f32;
    }
    bands
}

/// A read-only snapshot of meter state, safe to use off the audio thread.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct MeterSnapshot {
    pub rms: f32,
    pub peak: f32,
    pub peak_hold: f32,
    pub clipped: bool,
    pub waveform: Vec<f32>,
    /// Per-band normalised magnitudes [0.0–1.0], NUM_BANDS entries.
    pub bands: [f32; NUM_BANDS],
}

/// Convert linear gain [0.0, ∞) to fixed-point usize.
#[inline]
fn lin_to_fixed(x: f32) -> usize {
    (x.clamp(0.0, 2.0) * SCALE as f32) as usize
}

/// Convert fixed-point usize back to linear gain.
#[inline]
fn fixed_to_lin(x: usize) -> f32 {
    x as f32 / SCALE as f32
}

/// Aggregated meter data for the entire routing graph.
///
/// Contains per-device-channel meters that the TUI reads. Each entry is
/// keyed by direction, device alias and channel.
#[derive(Debug, Ord, PartialOrd, PartialEq, Eq)]
pub struct MeterKey {
    pub alias: String,
    pub channel: usize,
    pub input: bool,
}
impl MeterKey {
    fn new(alias: &str, channel: usize, input: bool) -> Self {
        Self {
            alias: alias.to_owned(),
            channel,
            input,
        }
    }
}
#[derive(Default)]
pub struct MeterBank {
    pub direct: AtomicBool,
    pub inline: AtomicBool,
    enabled: Arc<AtomicBool>,
    counters: Arc<RouteCounters>,
    pub meters: Vec<(MeterKey, Arc<ChannelMeter>)>,
}

impl MeterBank {
    // Per-app streams have independent clocks. Report the strongest observed
    // peak and combined RMS power for each logical input channel. The actual
    // post-mix levels (including any clipping) remain on the output meter.
    pub fn logical_levels(
        &self,
        detail: bool,
    ) -> std::collections::BTreeMap<MeterKey, MeterSnapshot> {
        let mut levels = std::collections::BTreeMap::new();
        for (key, meter) in &self.meters {
            let alias = if crate::app_capture::private_uid(&key.alias).is_some() {
                crate::app_capture::SOURCE
            } else {
                &key.alias
            };
            let value = meter.read(detail);
            levels
                .entry(MeterKey::new(alias, key.channel, key.input))
                .and_modify(|level: &mut MeterSnapshot| {
                    level.peak = level.peak.max(value.peak);
                    level.peak_hold = level.peak_hold.max(value.peak_hold);
                    level.rms = level.rms.hypot(value.rms);
                    level.clipped |= value.clipped;
                })
                .or_insert(value);
        }
        levels
    }

    pub fn monitor_label(&self) -> &'static str {
        if self.inline.load(Ordering::Relaxed) {
            " Inline"
        } else if self.direct.load(Ordering::Relaxed) {
            " Direct"
        } else {
            ""
        }
    }

    // Error callbacks may outlive a plan. Share counters with retained
    // streams while each stream separately records its own invalidation.
    pub fn inherit(&mut self, previous: &Self) {
        self.enabled = previous.enabled.clone();
        self.counters = previous.counters.clone();
        self.direct
            .store(previous.direct.load(Ordering::Relaxed), Ordering::Relaxed);
        self.inline
            .store(previous.inline.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    // Error callbacks only need counters. Avoid keeping entire generations
    // of disconnected channel histories alive with long-lived streams.
    pub fn signals(&self) -> Self {
        Self {
            enabled: self.enabled.clone(),
            counters: self.counters.clone(),
            direct: Default::default(),
            inline: Default::default(),
            meters: Vec::new(),
        }
    }

    // Keep writer claims and history intact when both stream directions
    // and the complete set of routed channels remain compatible.
    pub fn preserve_alias(&mut self, previous: &Self, alias: &str) -> bool {
        let matches = |(key, _): &&(MeterKey, Arc<ChannelMeter>)| key.alias == alias;
        if !self
            .meters
            .iter()
            .filter(matches)
            .map(|(k, _)| k)
            .eq(previous.meters.iter().filter(matches).map(|(k, _)| k))
        {
            return false;
        }
        for (key, meter) in &mut self.meters {
            if key.alias == alias {
                let index = previous
                    .meters
                    .binary_search_by(|(k, _)| k.cmp(key))
                    .unwrap();
                *meter = previous.meters[index].1.clone();
            }
        }
        true
    }

    pub fn invalidate_streams(&self) {
        self.counters.invalidated.store(true, Ordering::Relaxed);
    }

    pub fn take_invalidation(&self) -> bool {
        self.counters.invalidated.swap(false, Ordering::Relaxed)
    }

    pub fn xrun(&self, input: bool) {
        let counter = if input {
            &self.counters.input_xruns
        } else {
            &self.counters.output_xruns
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn take_xruns(&self) -> (usize, usize) {
        (
            self.counters.input_xruns.swap(0, Ordering::Relaxed),
            self.counters.output_xruns.swap(0, Ordering::Relaxed),
        )
    }

    pub fn callback_stats(&self) -> ((usize, usize), (usize, usize)) {
        (
            self.counters.input.snapshot(),
            self.counters.output.snapshot(),
        )
    }

    pub fn take_route_counts(&self) -> (usize, usize, usize) {
        (
            self.counters.dropped.swap(0, Ordering::Relaxed),
            self.counters.starved.swap(0, Ordering::Relaxed),
            self.counters.trimmed.swap(0, Ordering::Relaxed),
        )
    }

    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            enabled: Default::default(),
            counters: Default::default(),
            direct: Default::default(),
            inline: Default::default(),
            meters: vec![],
        }
    }

    /// Silence is valid audio. Priming or short reads do not count as flow.
    pub fn flow_cursors(&self) -> Vec<usize> {
        self.meters
            .iter()
            .filter(|(key, _)| key.channel == 0)
            .flat_map(|(_, m)| m.histories())
            .filter(|h| h.busy.load(Ordering::Acquire))
            .map(|h| h.complete.load(Ordering::Acquire))
            .collect()
    }

    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Relaxed);
    }
    pub fn enable(&self) {
        self.enabled.store(true, Ordering::Relaxed);
    }
    /// Build a meter bank for every channel referenced in the plan.
    ///
    /// Per-channel meters (key `alias:N`, 1-based) are created for every
    /// channel referenced by a route.  Additionally, a representative meter
    /// (key `alias:0`) is created for each device, fed by a mono down-mix of
    /// the device's OS-reported preferred channels.  The TUI visualises this
    /// representative meter so every device shows activity regardless of
    /// which channels are routed.
    pub fn for_plan(
        plan: &crate::validate::ValidatedConfig,
        resolved: &crate::devices::ResolvedAudioDevices,
    ) -> Self {
        use std::collections::BTreeMap;

        let mut keys: BTreeMap<MeterKey, ()> = BTreeMap::new();

        for route in &plan.routes {
            // Source device channels — only the channels actually routed.
            for &ch in &route.from_channels {
                keys.insert(MeterKey::new(&route.from, ch as usize, true), ());
            }

            // Destination device channels — only the channels actually routed.
            for &ch in &route.to_channels {
                keys.insert(MeterKey::new(&route.to, ch as usize, false), ());
            }
        }

        // Representative meter (mono down-mix of preferred channels) for each
        // resolved device.
        for (alias, dev) in &resolved.devices {
            if dev.input_config.is_some() {
                keys.insert(MeterKey::new(alias, 0, true), ());
            }
            if dev.output_config.is_some() {
                keys.insert(MeterKey::new(alias, 0, false), ());
            }
        }

        let meters = keys
            .into_keys()
            .map(|k| (k, Arc::new(ChannelMeter::new())))
            .collect();

        Self {
            meters,
            direct: Default::default(),
            inline: Default::default(),
            enabled: Default::default(),
            counters: Default::default(),
        }
    }

    /// Look up the meter for a specific device + channel pair.
    pub fn get(&self, device: &str, channel: usize, input: bool) -> Option<&Arc<ChannelMeter>> {
        let key = MeterKey::new(device, channel, input);
        self.meters.iter().find(|(k, _)| k == &key).map(|(_, m)| m)
    }

    /// Reset clip indicators and peak-hold on all meters.
    pub fn reset_all_peaks(&self) {
        for (_, m) in &self.meters {
            m.reset_peak();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn update(writer: &Writer, data: &[f32]) {
        writer
            .history()
            .record::<false>(data.iter().copied(), data.len());
    }

    #[test]
    fn private_app_levels_share_one_meter_per_channel() {
        let mut bank = MeterBank::empty();
        let mut writers = vec![];
        for (suffix, value) in [("a", 0.3), ("b", 0.4)] {
            let alias = format!("app:{}{}", crate::app_capture::PRIVATE_PREFIX, suffix);
            let meter = Arc::new(ChannelMeter::new());
            let writer = meter.claim(false).unwrap();
            update(&writer, &[value; 256]);
            bank.meters.push((MeterKey::new(&alias, 1, true), meter));
            writers.push(writer);
        }
        let levels = bank.logical_levels(false);
        assert_eq!(levels.len(), 1);
        let level = &levels[&MeterKey::new(crate::app_capture::SOURCE, 1, true)];
        assert!((level.rms - 0.5).abs() < 0.002);
        assert!((level.peak - 0.4).abs() < 0.002);
    }

    #[test]
    fn fixed_point_roundtrip() {
        for x in [0.0f32, 0.1, 0.5, 0.99, 1.0] {
            let fixed = lin_to_fixed(x);
            let back = fixed_to_lin(fixed);
            assert!(
                (back - x).abs() < 0.002,
                "roundtrip failed for {x}: got {back}"
            );
        }
    }

    #[test]
    fn silence_produces_zero() {
        let m = Arc::new(ChannelMeter::new());
        let writer = m.claim(false).unwrap();
        update(&writer, &[0.0; 256]);
        let s = m.snapshot();
        assert!(s.rms < 0.001);
        assert!(s.peak < 0.001);
    }

    #[test]
    fn full_scale_produces_unity() {
        let m = Arc::new(ChannelMeter::new());
        let writer = m.claim(false).unwrap();
        update(&writer, &[1.0; 256]);
        let s = m.snapshot();
        assert!((s.peak - 1.0).abs() < 0.002);
        assert!((s.rms - 1.0).abs() < 0.002);
    }

    #[test]
    fn clip_detected() {
        let m = Arc::new(ChannelMeter::new());
        let writer = m.claim(false).unwrap();
        update(&writer, &[1.5, -1.2, 0.5]);
        let s = m.snapshot();
        assert!(s.clipped);
    }

    #[test]
    fn waveform_is_populated() {
        let m = Arc::new(ChannelMeter::new());
        let writer = m.claim(false).unwrap();
        // Push enough samples to fill waveform.
        let samples: Vec<f32> = (0..512).map(|i| (i as f32 * 0.01).sin()).collect();
        update(&writer, &samples);
        let s = m.snapshot();
        assert!(!s.waveform.is_empty());
        // At least some non-zero values.
        assert!(s.waveform.iter().any(|&v| v > 0.0));
    }

    #[test]
    fn reset_clears_clip() {
        let m = Arc::new(ChannelMeter::new());
        let writer = m.claim(false).unwrap();
        update(&writer, &[1.5]);
        assert!(m.snapshot().clipped);
        m.reset_peak();
        assert!(!m.snapshot().clipped);
        assert!(m.snapshot().peak_hold < 0.001);
    }

    #[test]
    fn callback_stats_are_opt_in_and_keep_last_observed_period() {
        let bank = MeterBank::empty();
        let mut meters = StreamMeters::new(&bank, "test", 2, 2, false);
        meters.trace_callbacks = false;
        meters.input_callback(512);
        meters.output_callback(512);
        assert_eq!(bank.callback_stats(), ((0, 0), (0, 0)));
        meters.trace_callbacks = true;
        meters.input_callback(64);
        meters.input_callback(128);
        meters.output_callback(256);
        assert_eq!(bank.callback_stats(), ((2, 128), (1, 256)));
        assert_eq!(bank.callback_stats(), ((0, 128), (0, 256)));
    }

    #[test]
    fn interval_counts_aggregate_even_without_tui() {
        let bank = MeterBank::empty();
        let input = StreamMeters::new(&bank, "in", 1, 1, true);
        let output = StreamMeters::new(&bank, "out", 2, 2, false);
        input.dropped(12);
        output.starved(3);
        output.trimmed(14);
        output.starved(0);
        output.starved(2);
        assert_eq!(bank.take_route_counts(), (12, 5, 14));
        assert_eq!(bank.take_route_counts(), (0, 0, 0));
    }

    #[test]
    fn flow_requires_full_routed_blocks() {
        let mut bank = MeterBank::empty();
        bank.meters.push((
            MeterKey::new("out", 0, false),
            Arc::new(ChannelMeter::new()),
        ));
        let mut stream = StreamMeters::new(&bank, "out", 1, 1, false);
        bank.enable();
        stream.update_block(&[0.; 15], false);
        assert_eq!(bank.flow_cursors(), vec![0]);
        stream.update_block(&[0.; 15], true);
        assert_eq!(bank.flow_cursors(), vec![2]);
        stream.update_block(&[0.; 15], false);
        assert_eq!(bank.flow_cursors(), vec![0]);
    }
    #[test]
    fn duplex_irregular_blocks_and_headless() {
        let mut bank = MeterBank::empty();
        for i in 0..=2 {
            for input in [true, false] {
                bank.meters.push((
                    MeterKey::new("dev", i, input),
                    Arc::new(ChannelMeter::new()),
                ));
            }
        }
        let mut input = StreamMeters::new(&bank, "dev", 2, 1, true);
        let mut output = StreamMeters::new(&bank, "dev", 2, 2, false);
        let mono = bank.get("dev", 0, true).unwrap();
        input.update(&[1.5, 0.]);
        assert!(!mono.snapshot().clipped);
        bank.enable();
        let mut phase = 0;
        for block in [0, 1, 33, 80, 128, 511, 4097] {
            let mut data = vec![];
            for _ in 0..block {
                let sample = (std::f32::consts::TAU * (phase % 48) as f32 / 48.).sin();
                data.extend([sample, -1.1]);
                phase += 1;
            }
            data.push(5.);
            input.update(&data);
            output.update(&vec![0.1; block * 2]);
        }
        let snap = mono.snapshot();
        assert!(!snap.clipped);
        assert!(snap.bands[8] > 0.99);
        assert!(snap.bands[6] < 0.1);
        let routed = bank.get("dev", 2, true).unwrap().snapshot();
        assert!(routed.clipped);
        assert_eq!(routed.bands, [0.; NUM_BANDS]);
        let mono = bank.get("dev", 0, false).unwrap();
        assert!(!bank.get("dev", 2, false).unwrap().snapshot().clipped);
        output.update(&[0.2, 0.4]);
        assert!((mono.snapshot().rms - 0.3).abs() < 0.001);
        drop(input);
        assert!((mono.snapshot().rms - 0.3).abs() < 0.001);
    }
}
