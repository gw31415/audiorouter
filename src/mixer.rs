//! Mixer math: gain conversion, channel mapping, summing, and limiter.
//!
//! All functions here are pure (no CPAL), making them unit-testable.

#[cfg(test)]
use audiorouter_core::composite::linear_gain as db_to_linear;

/// Channel-linked sample-peak limiter. Each callback already owns the whole
/// mixed block, so even its first frame can use the block peak without queuing
/// audio. Keep one instance per output stream, after the final sum.
#[derive(Debug)]
pub(crate) struct PeakLimiter {
    gain: f64,
    has_history: bool,
    attack_frames: usize,
    hold_left: usize,
    hold_frames: usize,
    release: f64,
}

impl PeakLimiter {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            gain: 1.,
            has_history: false,
            attack_frames: (rate * 0.001).round().max(1.) as usize,
            hold_left: 0,
            hold_frames: (rate * 0.025).ceil() as usize,
            release: -(-1. / (rate * 0.080)).exp_m1(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.has_history = false;
        self.gain = 1.;
        self.hold_left = 0;
    }

    pub(crate) fn process(&mut self, data: &mut [f32], channels: usize) {
        if channels == 0 {
            data.fill(0.);
            return;
        }
        if data.is_empty() {
            return;
        }
        let continuing = self.has_history;
        self.has_history = true;
        let mut peak = 0f32;
        for sample in &mut *data {
            if !sample.is_finite() {
                *sample = 0.;
            }
            peak = peak.max(sample.abs());
        }
        if peak <= 1. && self.gain == 1. {
            return;
        }

        let ceiling = 1. / f64::from(peak.max(1.));
        if ceiling <= self.gain {
            // Smooth the transition only when a previous block exists. Use
            // at most 1 ms already available before the first unsafe frame.
            // An overload at frame zero still requires immediate attenuation.
            let mut start = 0;
            if continuing && ceiling < self.gain {
                let first = data
                    .iter()
                    .position(|x| f64::from(x.abs()) * self.gain > 1.)
                    .unwrap_or(0)
                    / channels;
                let ramp = first.min(self.attack_frames);
                start = first * channels;
                let before = start - ramp * channels;
                if self.gain != 1. {
                    Self::scale(&mut data[..before], self.gain);
                }
                for (i, frame) in data[before..start].chunks_mut(channels).enumerate() {
                    let t = i as f64 / ramp as f64;
                    let eased = t * t * (3. - 2. * t);
                    Self::scale(frame, self.gain + (ceiling - self.gain) * eased);
                }
            }
            self.gain = ceiling;
            self.hold_left = self.hold_frames;
            Self::scale(&mut data[start..], self.gain);
            return;
        }

        // Count frames, not callbacks. A release may start partway through a
        // block. Use f64 for the envelope so it converges even at high rates.
        for frame in data.chunks_mut(channels) {
            if self.hold_left > 0 {
                self.hold_left -= 1;
            } else {
                self.gain += (1. - self.gain) * self.release;
                if ceiling == 1. && self.gain as f32 == 1. {
                    // Unity is a bypass, not a new peak or a stream reset.
                    self.gain = 1.;
                    break;
                }
                if self.gain >= ceiling {
                    self.gain = ceiling;
                    self.hold_left = self.hold_frames;
                }
            }
            Self::scale(frame, self.gain);
        }
    }

    #[inline]
    fn scale(samples: &mut [f32], gain: f64) {
        // The peak already bounds every product. Guard rounding of the f32
        // reciprocal, including subnormal gains on extreme finite input.
        for sample in samples {
            *sample = (*sample * gain as f32).clamp(-1., 1.);
        }
    }
}

/// Mix one interleaved route using 1-based channel pairs. The first route
/// initializes all destinations, including unmapped channels and partial tails.
/// Later routes add to complete frames only. Specialize both paths at compile time.
pub fn render_route<const ADD: bool>(
    input: &[f32],
    input_channels: usize,
    output: &mut [f32],
    output_channels: usize,
    from: &[usize],
    to: &[usize],
    gain: f32,
) {
    if gain == 0. || !gain.is_finite() || input_channels == 0 || output_channels == 0 {
        if !ADD {
            output.fill(0.);
        }
        return;
    }
    let scale = |x: f32| if x.is_finite() { x * gain } else { 0. };
    let store = |dst: &mut f32, sample| {
        if ADD {
            *dst += sample;
        } else {
            *dst = sample;
        }
    };
    if matches!(
        (input_channels, output_channels, from, to),
        (1, 2, [1, 1], [1, 2] | [2, 1])
    ) {
        let frames = input.len().min(output.len() / 2);
        let (stereo, tail) = output.split_at_mut(2 * frames);
        for (&src, frame) in input.iter().zip(stereo.as_chunks_mut::<2>().0) {
            let sample = scale(src);
            store(&mut frame[0], sample);
            store(&mut frame[1], sample);
        }
        if !ADD {
            tail.fill(0.);
        }
        return;
    }
    let n = input.len().min(output.len());
    let contiguous = match (input_channels, output_channels, from, to) {
        (1, 1, [1], [1]) => Some(n),
        (2, 2, [1, 2], [1, 2]) => Some(n & !1),
        (a, b, src, dst) if a == b && src == dst && src.iter().copied().eq(1..=a) => {
            Some(n - n % a)
        }
        _ => None,
    };
    if let Some(n) = contiguous {
        for (dst, &src) in output[..n].iter_mut().zip(&input[..n]) {
            store(dst, scale(src));
        }
        if !ADD {
            output[n..].fill(0.);
        }
        return;
    }

    // Arbitrary maps can repeat a destination, even on the first route.
    if !ADD {
        output.fill(0.);
    }
    // Validate each pair once. An out-of-range index must never reach a later frame.
    for (&from, &to) in from.iter().zip(to) {
        if !(1..=input_channels).contains(&from) || !(1..=output_channels).contains(&to) {
            continue;
        }
        let src = input.chunks_exact(input_channels);
        let dst = output.chunks_exact_mut(output_channels);
        for (src, dst) in src.zip(dst) {
            let sample = src[from - 1];
            if sample.is_finite() {
                dst[to - 1] += sample * gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_route_replaces_garbage_and_clears_tail() {
        let input = [0.25, f32::NAN, -0.5, f32::INFINITY, 0.75];
        for &(width, channels, from, to) in &[
            (1, 1, &[1][..], &[1][..]),
            (2, 2, &[1, 2], &[1, 2]),
            (1, 2, &[1, 1], &[1, 2]),
            (1, 2, &[1, 1], &[2, 1]),
            (2, 2, &[0, 3, 2, 1], &[1, 2, 1, 1]),
            (3, 3, &[1, 2, 3], &[1, 2, 3]),
            (1, 2, &[1, 1], &[1, 1]),
            (0, 2, &[], &[]),
        ] {
            for gain in [0., 0.5, 1.] {
                for n in 0..=11 {
                    let mut out = [f32::NAN; 11];
                    let mut expected = [0.; 11];
                    render_route::<false>(&input, width, &mut out[..n], channels, from, to, gain);
                    // Independent scalar reference for both specializations.
                    if width > 0 {
                        for (src, dst) in input
                            .chunks_exact(width)
                            .zip(expected[..n].chunks_exact_mut(channels))
                        {
                            for (&i, &j) in from.iter().zip(to) {
                                if let (Some(&x), Some(y)) =
                                    (src.get(i.wrapping_sub(1)), dst.get_mut(j.wrapping_sub(1)))
                                    && x.is_finite()
                                {
                                    *y += x * gain;
                                }
                            }
                        }
                    }
                    let mut added = [0.; 11];
                    render_route::<true>(&input, width, &mut added[..n], channels, from, to, gain);
                    assert_eq!(added, expected);
                    assert_eq!(&out[..n], &expected[..n]);
                }
            }
        }
    }

    #[test]
    fn mono_add_preserves_other_routes_and_partial_frames() {
        for to in [[1, 2], [2, 1]] {
            let mut output = [1., 2., 3., 4., 5.];
            for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                render_route::<true>(&[1., 2.], 1, &mut output, 2, &[1, 1], &to, invalid);
            }
            render_route::<true>(&[0.5, f32::NAN, 4.], 1, &mut output, 2, &[1, 1], &to, 0.5);
            assert_eq!(output, [1.25, 2.25, 3., 4., 5.]);
        }
    }

    #[test]
    fn invalid_pairs_and_partial_frames_cannot_bleed_into_neighbors() {
        let mut output = [0.; 5];
        render_route::<true>(
            &[1., 2., 3., 4., 5.],
            2,
            &mut output,
            2,
            &[3, 1, 0, usize::MAX, 2, 1],
            &[1, 3, 2, 1, 2, 2],
            1.,
        );
        assert_eq!(output, [0., 3., 0., 7., 0.]);
    }

    #[test]
    fn nonfinite_sources_do_not_poison_other_routes() {
        let mut output = [0.5; 4];
        let input = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.25];
        render_route::<true>(&input, 2, &mut output, 2, &[1, 2], &[1, 2], 1.);
        render_route::<true>(&input, 2, &mut output, 2, &[2, 1], &[1, 2], 1.);
        assert_eq!(output, [0.5, 0.5, 0.75, 0.75]);
    }

    #[test]
    fn db_to_linear_zero_db() {
        let gain = db_to_linear(0.0);
        assert!((gain - 1.0).abs() < 1e-5);
    }

    #[test]
    fn db_to_linear_minus_six() {
        let gain = db_to_linear(-6.0);
        // -6 dB ≈ 0.501
        assert!((gain - 0.5012).abs() < 0.001);
    }

    #[test]
    fn db_to_linear_plus_six() {
        let gain = db_to_linear(6.0);
        // +6 dB ≈ 1.995
        assert!((gain - 1.9952).abs() < 0.001);
    }

    #[test]
    fn limiter_bypasses_clean_audio_bit_exactly_and_resets() {
        let mut limiter = PeakLimiter::new(48000);
        let clean = [-1., -0., f32::from_bits(1), 0.314, 1.];
        let mut data = clean;
        limiter.process(&mut data, 1);
        assert_eq!(data.map(f32::to_bits), clean.map(f32::to_bits));
        limiter.process(&mut [8.], 1);
        limiter.reset();
        limiter.process(&mut data, 1);
        assert_eq!(data.map(f32::to_bits), clean.map(f32::to_bits));
    }

    #[test]
    fn limiter_preserves_stereo_balance_and_impulse_timing() {
        let mut limiter = PeakLimiter::new(48000);
        let mut data = [0.2, -0.4, 0., 0., -4., 1., 0., 0.];
        limiter.process(&mut data, 2);
        assert_eq!(data, [0.05, -0.1, 0., 0., -1., 0.25, 0., 0.]);
        let mut first = [2., 8.];
        limiter.process(&mut first, 2);
        assert_eq!(first, [0.25, 1.]);
        let mut silence = [0.; 256];
        limiter.process(&mut silence, 2);
        assert_eq!(silence, [0.; 256]);
    }

    #[test]
    fn limiter_smooths_late_overload_without_shifting_or_unlinking_frames() {
        let mut limiter = PeakLimiter::new(48000);
        limiter.process(&mut [0.8; 32], 2);
        let mut block = [0.8, -0.4].repeat(128);
        block.extend([0.8, 1.5, 2., -0.5]);
        limiter.process(&mut block, 2);
        assert_eq!(&block[..160], &[0.8, -0.4].repeat(80));
        for pair in block[..256].as_chunks::<2>().0 {
            assert_eq!(pair[0], -2. * pair[1]);
        }
        for i in 81..=128 {
            let step = block[2 * i - 2] - block[2 * i];
            assert!((0.0..0.013).contains(&step));
        }
        assert_eq!(&block[256..], &[0.4, 0.75, 1., -0.25]);
        limiter.reset();
        limiter.process(&mut [], 1);
        let mut first = [0.8, 0.8, 2.];
        limiter.process(&mut first, 1);
        assert_eq!(first, [0.4, 0.4, 1.]);
    }

    #[test]
    fn limiter_keeps_history_after_release_to_unity() {
        let mut limiter = PeakLimiter::new(48000);
        limiter.process(&mut [2.], 1);
        limiter.process(&mut vec![0.; 96000], 1);
        assert_eq!((limiter.gain, limiter.hold_left), (1., 0));
        let mut data = [0.8, 0.8, 0.8, 2.];
        limiter.process(&mut data, 1);
        assert_eq!(data[0], 0.8);
        assert!(data[0] > data[1] && data[1] > data[2] && data[2] > 0.4);
        assert_eq!(data[3], 1.);
    }

    #[test]
    fn limiter_hold_and_release_follow_elapsed_frames_across_variable_blocks() {
        for rate in [8000, 44100, 48000, 96000, 192000] {
            let mut limiter = PeakLimiter::new(rate);
            limiter.process(&mut [2., -2.], 2);
            let hold = (rate as usize).div_ceil(40);
            let tau = rate as usize * 80 / 1000;
            let mut samples = vec![1.; (hold + tau) * 2];
            let mut rest = samples.as_mut_slice();
            for size in [1, 31, 127, 256, 64].into_iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (block, tail) = rest.split_at_mut(rest.len().min(size * 2));
                limiter.process(block, 2);
                rest = tail;
            }
            assert!(samples[..hold * 2].iter().all(|&v| v == 0.5));
            assert!(samples[hold * 2] > 0.5);
            assert!(samples.as_chunks::<2>().0.iter().all(|c| c[0] == c[1]));
            assert!(
                samples
                    .windows(2)
                    .all(|w| w[1] >= w[0] && w[1] - w[0] < 0.001)
            );
            assert!((samples.last().unwrap() - (1. - 0.5 / std::f32::consts::E)).abs() < 1e-6);
            limiter.process(&mut vec![0.; rate as usize * 2], 1);
            assert_eq!(limiter.gain, 1.);
        }
    }

    #[test]
    fn limiter_protects_all_samples_during_release_and_rejects_nonfinite_values() {
        let mut limiter = PeakLimiter::new(48000);
        let mut input = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.3];
        limiter.process(&mut input, 2);
        assert_eq!(input, [0., 0., 0., -0.3]);
        for peak in [8., 1.9, 1.0001, 7.1, f32::MAX, 4.] {
            let mut block = vec![0.5; 24001];
            *block.last_mut().unwrap() = -peak;
            limiter.process(&mut block, 2);
            assert!(block.iter().all(|v| v.is_finite() && v.abs() <= 1.));
        }
        limiter.process(&mut input, 0);
        assert_eq!(input, [0.; 4]);
    }

    #[test]
    fn limiter_sine_error_relative_to_linear_attenuation_vs_clipping() {
        // A 50 Hz sine at 2x full scale. Peak spacing is longer than each
        // callback, so a per-block normalizer without hold would distort it.
        let reference: Vec<f32> = (0..48000)
            .map(|i| (std::f64::consts::TAU * (i % 960) as f64 / 960.).cos() as f32)
            .collect();
        let input: Vec<_> = reference.iter().map(|x| 2. * x).collect();
        let mut limited = input.clone();
        let mut limiter = PeakLimiter::new(48000);
        for block in limited.chunks_mut(64) {
            limiter.process(block, 1);
        }
        let rms_error = |signal: &[f32]| {
            (signal
                .iter()
                .zip(&reference)
                .map(|(x, r)| f64::from(x - r).powi(2))
                .sum::<f64>()
                / signal.len() as f64)
                .sqrt()
        };
        let clipped: Vec<_> = input.iter().map(|x| x.clamp(-1., 1.)).collect();
        let (new, old) = (rms_error(&limited), rms_error(&clipped));
        eprintln!("50 Hz, 2x full scale RMS error: limited={new:.8}, clipped={old:.8}");
        assert!(new < 1e-7 && old > 0.2);
    }

    #[test]
    fn stereo_passthrough() {
        // 2 frames, 2 channels
        let input = vec![0.1f32, 0.2, 0.3, 0.4];
        let mut output = vec![0.0f32; 4];

        render_route::<true>(
            &input,
            2,           // input_channels
            &mut output, // output
            2,           // output_channels
            &[1, 2],     // from_channels (1-based)
            &[1, 2],     // to_channels (1-based)
            1.0,         // gain
        );

        assert_eq!(output, input);
    }

    #[test]
    fn mono_to_stereo() {
        // 2 frames, 1 channel
        let input = vec![0.5f32, 0.7];
        let mut output = vec![0.0f32; 4]; // 2 frames * 2 channels

        render_route::<true>(
            &input,
            1, // input_channels
            &mut output,
            2,       // output_channels
            &[1, 1], // ch1 -> ch1 and ch1 -> ch2
            &[1, 2],
            1.0,
        );

        // frame 0: ch1=0.5, ch2=0.5
        // frame 1: ch1=0.7, ch2=0.7
        assert!((output[0] - 0.5).abs() < 1e-6);
        assert!((output[1] - 0.5).abs() < 1e-6);
        assert!((output[2] - 0.7).abs() < 1e-6);
        assert!((output[3] - 0.7).abs() < 1e-6);
    }

    #[test]
    fn summing_multiple_routes() {
        // Two routes targeting the same output
        let input_a = vec![0.3f32, 0.4];
        let input_b = vec![0.1f32, 0.2];
        let mut output = vec![0.0f32; 4]; // 2 frames * 2 channels

        // Route A: stereo passthrough
        render_route::<true>(&input_a, 1, &mut output, 2, &[1, 1], &[1, 2], 1.0);
        // Route B: add into same output
        render_route::<true>(&input_b, 1, &mut output, 2, &[1, 1], &[1, 2], 1.0);

        // frame 0: ch1 = 0.3 + 0.1 = 0.4, ch2 = same
        // frame 1: ch1 = 0.4 + 0.2 = 0.6, ch2 = same
        assert!((output[0] - 0.4).abs() < 1e-6);
        assert!((output[1] - 0.4).abs() < 1e-6);
        assert!((output[2] - 0.6).abs() < 1e-6);
        assert!((output[3] - 0.6).abs() < 1e-6);
    }

    #[test]
    fn fanout_one_input_to_two_outputs() {
        let input = vec![0.5f32, 0.6, 0.7, 0.8]; // 2 frames * 2ch
        let mut output_a = vec![0.0f32; 4];
        let mut output_b = vec![0.0f32; 4];

        // Route to output A
        render_route::<true>(&input, 2, &mut output_a, 2, &[1, 2], &[1, 2], 1.0);
        // Same route to output B (non-destructive: input unchanged)
        render_route::<true>(&input, 2, &mut output_b, 2, &[1, 2], &[1, 2], 1.0);

        // Both outputs receive the same data
        assert_eq!(output_a, output_b);
        assert_eq!(output_a, input);
    }

    #[test]
    fn gain_applied() {
        let input = vec![0.5f32, 0.5];
        let mut output = vec![0.0f32; 4];
        let gain = db_to_linear(-6.0);

        render_route::<true>(&input, 1, &mut output, 2, &[1, 1], &[1, 2], gain);

        // 0.5 * 0.5012 ≈ 0.2506
        assert!((output[0] - (0.5 * gain)).abs() < 1e-5);
        assert!((output[1] - (0.5 * gain)).abs() < 1e-5);
    }

    #[test]
    fn muted_route_gain_zero() {
        let input = vec![0.5f32, 0.5];
        let mut output = vec![0.0f32; 4];

        render_route::<true>(&input, 1, &mut output, 2, &[1, 1], &[1, 2], 0.0);

        // All zeros — muted
        assert!(output.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn channel_remap_3_4_to_1_2() {
        // 4-channel input: ch3=0.3, ch4=0.4 in each frame
        let input = vec![
            0.0f32, 0.0, 0.3, 0.4, // frame 0
            0.0, 0.0, 0.5, 0.6, // frame 1
        ];
        let mut output = vec![0.0f32; 4]; // 2ch output, 2 frames

        render_route::<true>(
            &input,
            4, // 4 input channels
            &mut output,
            2,       // 2 output channels
            &[3, 4], // from physical ch3, ch4
            &[1, 2], // to physical ch1, ch2
            1.0,
        );

        assert!((output[0] - 0.3).abs() < 1e-6);
        assert!((output[1] - 0.4).abs() < 1e-6);
        assert!((output[2] - 0.5).abs() < 1e-6);
        assert!((output[3] - 0.6).abs() < 1e-6);
    }
}
