//! Bounded DSP for shared input instances and independent post-mix channels.
use anyhow::{Context, Result, bail, ensure};
use audiorouter_core::composite::{Instance, Operation, Plan};

pub trait Voice: Send {
    fn render(&mut self, samples: &mut [f32], values: &[u8; 8]) -> bool;
}
struct Link {
    index: usize,
    delay: Box<[f32]>,
    at: usize,
}
impl Link {
    fn add(&mut self, src: &[f32], dst: &mut [f32]) {
        if self.delay.is_empty() {
            for (s, d) in src.iter().zip(dst) {
                *d += *s;
            }
            return;
        }
        for (s, d) in src.iter().zip(dst) {
            *d += std::mem::replace(&mut self.delay[self.at], *s);
            self.at += 1;
            if self.at == self.delay.len() {
                self.at = 0;
            }
        }
    }
}
enum Op {
    Gain(f32),
    Denoise(crate::denoise::Denoise),
    Mix,
    Voice(Box<dyn Voice>, [u8; 8]),
}
struct Step {
    op: Op,
    sources: Vec<Link>,
}
pub struct Prepared {
    blocks: Vec<Box<[f32]>>,
    steps: Vec<Step>,
    result: usize,
    failed: bool,
}
impl Prepared {
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }
    pub fn prepare(
        plan: Plan,
        frames: usize,
        budget: &mut usize,
        mut voice: impl FnMut() -> Result<Box<dyn Voice>>,
    ) -> Result<Self> {
        ensure!((1..=8192).contains(&frames), "unsupported composite period");
        let samples = (plan.steps.len() + 1)
            .checked_mul(frames)
            .and_then(|v| v.checked_add(plan.delay_storage))
            .context("composite size")?;
        *budget = budget
            .checked_sub(samples)
            .context("composite buffer budget exceeded")?;
        let mut steps = vec![];
        for step in plan.steps {
            let op = match step.operation {
                Operation::Gain(v) => Op::Gain(v),
                Operation::Denoise(db) => {
                    *budget = budget
                        .checked_sub(65536)
                        .context("denoise state budget exceeded")?;
                    Op::Denoise(crate::denoise::Denoise::new(db)?)
                }
                Operation::Mix => Op::Mix,
                Operation::Koe([a, b]) => {
                    let mut data = [0; 8];
                    data[..4].copy_from_slice(&a.to_le_bytes());
                    data[4..].copy_from_slice(&b.to_le_bytes());
                    Op::Voice(voice()?, data)
                }
            };
            let sources = step
                .sources
                .into_iter()
                .map(|(index, n)| Link {
                    index,
                    delay: vec![0.; n].into_boxed_slice(),
                    at: 0,
                })
                .collect();
            steps.push(Step { op, sources });
        }
        Ok(Self {
            blocks: (0..=steps.len())
                .map(|_| vec![0.; frames].into_boxed_slice())
                .collect(),
            steps,
            result: plan.result,
            failed: false,
        })
    }
    pub fn process(&mut self, input: &[f32]) -> &[f32] {
        let frames = input.len();
        self.blocks[0][..frames].copy_from_slice(input);
        self.render_loaded(frames)
    }
    fn render_loaded(&mut self, frames: usize) -> &[f32] {
        self.failed |= self.blocks[0][..frames].iter().any(|x| !x.is_finite());
        for (i, step) in self.steps.iter_mut().enumerate() {
            if self.failed {
                break;
            }
            let (previous, next) = self.blocks.split_at_mut(i + 1);
            let dst = &mut next[0][..frames];
            dst.fill(0.);
            for src in &mut step.sources {
                src.add(&previous[src.index][..frames], dst);
            }
            match &mut step.op {
                Op::Mix => (),
                Op::Denoise(fx) => self.failed = !fx.process(dst),
                Op::Gain(v) => {
                    for d in dst.iter_mut() {
                        *d *= *v;
                    }
                }
                Op::Voice(fx, v) => self.failed = !fx.render(dst, v),
            }
            self.failed |= dst.iter().any(|x| !x.is_finite());
        }
        let result = &mut self.blocks[self.result][..frames];
        if self.failed {
            result.fill(0.)
        }
        result
    }
}
#[cfg(target_os = "macos")]
impl Voice for crate::inline_loader::Processor {
    fn render(&mut self, samples: &mut [f32], values: &[u8; 8]) -> bool {
        self.process(samples, values)
    }
}
pub(crate) fn open_voice(frames: usize) -> Result<Box<dyn Voice>> {
    #[cfg(target_os = "macos")]
    {
        use crate::distribution::mac::EFFECT_DRIVER;
        let uid = "Koe_UID";
        let dev = crate::direct_monitor::device_id(uid).context("Koe driver missing")?;
        ensure!(
            crate::audio::inline_monitor::provider(dev).as_deref() == Some(EFFECT_DRIVER),
            "Koe device identity mismatch"
        );
        let p = crate::inline_loader::load_composite_voice(frames as u32)
            .context("cannot open verified Koe effect")?;
        ensure!(
            p.latency_frames() == audiorouter_core::composite::KOE_DELAY,
            "unexpected Koe latency"
        );
        Ok(Box::new(p))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = frames;
        bail!("Koe requires macOS")
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    samples: usize,
    voices: usize,
}
impl Cost {
    pub fn used(before: (usize, usize), after: (usize, usize)) -> Self {
        Self {
            samples: before.0 - after.0,
            voices: before.1 - after.1,
        }
    }
    pub fn reserve(self, samples: &mut usize, voices: &mut usize) -> Result<()> {
        let remaining = samples
            .checked_sub(self.samples)
            .context("composite buffer budget exceeded")?;
        let available = voices
            .checked_sub(self.voices)
            .context("Koe instance budget exceeded")?;
        *samples = remaining;
        *voices = available;
        Ok(())
    }
}

/// The output callback owns one state per physical channel. Reuse the first
/// planar block of each processor for deinterleaving, even on short periods.
pub(crate) struct OutputFx {
    processors: Vec<Prepared>,
    block_samples: usize,
    pub failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl OutputFx {
    pub fn prepare(
        instance: &Instance,
        frames: usize,
        channels: usize,
        budget: &mut usize,
        voices: &mut usize,
    ) -> Result<Self> {
        Self::build(instance.compile()?, frames, channels, budget, || {
            *voices = voices
                .checked_sub(1)
                .context("Koe instance budget exceeded")?;
            open_voice(frames)
        })
    }
    fn build(
        plan: Plan,
        frames: usize,
        channels: usize,
        budget: &mut usize,
        mut voice: impl FnMut() -> Result<Box<dyn Voice>>,
    ) -> Result<Self> {
        ensure!(
            channels > 0 && (1..=8192).contains(&frames),
            "invalid output FX format"
        );
        let block_samples = frames.checked_mul(channels).context("output FX width")?;
        ensure!(block_samples <= *budget, "output FX buffer budget exceeded");
        let mut processors = Vec::new();
        for _ in 0..channels {
            processors.push(Prepared::prepare(plan.clone(), frames, budget, &mut voice)?);
        }
        Ok(Self {
            processors,
            block_samples,
            failed: Default::default(),
        })
    }
    pub fn process(&mut self, data: &mut [f32]) -> bool {
        use std::sync::atomic::Ordering;
        let channels = self.processors.len();
        if !data.len().is_multiple_of(channels) || self.failed.load(Ordering::Relaxed) {
            self.failed.store(true, Ordering::Release);
            data.fill(0.);
            return false;
        }
        for chunk in data.chunks_mut(self.block_samples) {
            for (channel, p) in self.processors.iter_mut().enumerate() {
                for (dst, frame) in p.blocks[0].iter_mut().zip(chunk.chunks_exact(channels)) {
                    *dst = frame[channel];
                }
                let processed = p.render_loaded(chunk.len() / channels);
                for (frame, sample) in chunk.chunks_exact_mut(channels).zip(processed) {
                    frame[channel] = *sample;
                }
                if p.failed() {
                    self.failed.store(true, Ordering::Release);
                    data.fill(0.);
                    return false;
                }
            }
        }
        true
    }
}

pub struct Bank {
    pub(crate) failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    routes: Vec<Option<usize>>,
    pub block_samples: usize,
    channels: usize,
    mono: Box<[f32]>,
    interleaved: Vec<Box<[f32]>>,
    processors: Vec<Prepared>,
}
impl Bank {
    pub fn prepare<'a>(
        routes: impl Iterator<Item = Option<&'a Instance>>,
        frames: usize,
        channels: usize,
        budget: &mut usize,
        voices: &mut usize,
    ) -> Result<Option<Self>> {
        ensure!(
            channels > 0 && (1..=8192).contains(&frames),
            "invalid composite format"
        );
        let block_samples = frames
            .checked_mul(channels)
            .context("composite stream width")?;
        let mut unique: Vec<&Instance> = vec![];
        let mut bank = Self {
            failed: Default::default(),
            routes: vec![],
            block_samples,
            channels,
            mono: Box::default(),
            interleaved: vec![],
            processors: vec![],
        };
        for instance in routes {
            let Some(inst) = instance else {
                bank.routes.push(None);
                continue;
            };
            let index = if let Some(i) = unique.iter().position(|a| a.id == inst.id) {
                ensure!(unique[i] == inst, "instance conflict");
                i
            } else {
                let plan = inst.compile()?;
                if channels > 1 {
                    // Extract channel 1 once per input. Each unique wet signal
                    // occupies one physical-width block, shared across sinks.
                    if unique.is_empty() {
                        *budget = budget
                            .checked_sub(frames)
                            .context("mono input buffer budget exceeded")?;
                        bank.mono = vec![0.; frames].into_boxed_slice();
                    }
                    *budget = budget
                        .checked_sub(block_samples)
                        .context("interleaved output buffer budget exceeded")?;
                    bank.interleaved
                        .push(vec![0.; block_samples].into_boxed_slice());
                }
                bank.processors
                    .push(Prepared::prepare(plan, frames, budget, || {
                        if *voices == 0 {
                            bail!("Koe instance budget exceeded")
                        }
                        *voices -= 1;
                        open_voice(frames)
                    })?);
                unique.push(inst);
                unique.len() - 1
            };
            bank.routes.push(Some(index));
        }
        Ok((!unique.is_empty()).then_some(bank))
    }
    pub fn matches(&self, routes: usize, channels: usize) -> bool {
        channels == self.channels && self.routes.len() == routes
    }
    pub fn render(&mut self, src: &[f32]) {
        if self.channels == 1 {
            for p in &mut self.processors {
                p.process(src);
                if p.failed() {
                    self.failed
                        .store(true, std::sync::atomic::Ordering::Release);
                }
            }
            return;
        }
        let mono = &mut self.mono[..src.len() / self.channels];
        for (dst, frame) in mono.iter_mut().zip(src.chunks_exact(self.channels)) {
            *dst = frame[0];
        }
        for (processor, block) in self.processors.iter_mut().zip(&mut self.interleaved) {
            // Other slots remain zero for the lifetime of this buffer.
            // Only explicit unprocessed routes can carry other channels.
            for (frame, value) in block
                .chunks_exact_mut(self.channels)
                .zip(processor.process(mono))
            {
                frame[0] = *value;
            }
            if processor.failed() {
                self.failed
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }
    pub fn output<'a>(&'a self, route: usize, src: &'a [f32]) -> &'a [f32] {
        if let Some(i) = self.routes[route] {
            if self.channels > 1 {
                return &self.interleaved[i][..src.len()];
            }
            let p = &self.processors[i];
            &p.blocks[p.result][..src.len()]
        } else {
            src
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audiorouter_core::composite::{Definition, Edge, Node};
    fn example() -> Instance {
        let definition: Definition =
            toml::from_str(include_str!("../design/graph/voice.toml")).unwrap();
        Instance {
            id: "shared".into(),
            definition,
            values: Default::default(),
        }
    }
    struct Delay([f32; 88], usize);
    impl Voice for Delay {
        fn render(&mut self, samples: &mut [f32], values: &[u8; 8]) -> bool {
            assert_eq!(f32::from_le_bytes(values[..4].try_into().unwrap()), 4.);
            for x in samples {
                std::mem::swap(x, &mut self.0[self.1]);
                self.1 = (self.1 + 1) % 88
            }
            true
        }
    }
    #[test]
    fn output_channels_keep_separate_history_and_fail_as_a_unit() {
        let plan = example().compile().unwrap();
        let mut fx =
            OutputFx::build(plan, 15, 2, &mut 1024, || Ok(Box::new(Delay([0.; 88], 0)))).unwrap();
        let mut data = [0.; 2 * 90];
        data[..2].copy_from_slice(&[1., -0.5]);
        assert!(fx.process(&mut data));
        assert_eq!(&data[..176], &[0.; 176]);
        assert!(data[176] > 0.);
        assert_eq!(data[177], -0.5 * data[176]);
        data.fill(1.);
        data[179] = f32::NAN;
        assert!(!fx.process(&mut data));
        assert_eq!(data, [0.; 180]);
        data.fill(1.);
        assert!(!fx.process(&mut data));
        assert_eq!(data, [0.; 180]);
    }

    #[test]
    fn output_reserves_all_channels_before_render() {
        let plan = example().compile().unwrap();
        let mut budget = (plan.steps.len() + 1) * 15;
        assert!(
            OutputFx::build(plan, 15, 2, &mut budget, || Ok(Box::new(Delay(
                [0.; 88], 0
            ))))
            .is_err()
        );
        assert!(OutputFx::prepare(&example(), 15, 1, &mut 1024, &mut 0).is_err());
    }

    #[test]
    fn parallel_paths_align_across_odd_blocks() {
        let mut fx = example();
        let d = &mut fx.definition;
        d.nodes.push(Node {
            id: "mix".into(),
            builtin: Some("mix".into()),
            plugin: None,
            gain_db: None,
            parameters: Default::default(),
            composite: None,
        });
        d.edges[2].to = ["mix".into(), "in".into()];
        d.edges.push(Edge {
            id: "dry".into(),
            from: ["trim".into(), "out".into()],
            to: ["mix".into(), "in".into()],
        });
        d.edges.push(Edge {
            id: "sum".into(),
            from: ["mix".into(), "out".into()],
            to: ["$out".into(), "wet".into()],
        });
        let p = fx.compile().unwrap();
        assert_eq!((p.latency, p.delay_storage), (88, 88));
        let mut budget = 1000;
        let mut dsp =
            Prepared::prepare(p, 15, &mut budget, || Ok(Box::new(Delay([0.; 88], 0)))).unwrap();
        let mut src = [0.; 15];
        src[0] = 1.;
        let mut samples = vec![];
        for _ in 0..10 {
            samples.extend_from_slice(dsp.process(&src));
            src.fill(0.);
        }
        assert_eq!(samples.iter().filter(|&&s| s != 0.).count(), 1);
        assert_eq!(samples[88], 2. * 10f32.powf(-3. / 20.));
        assert!(dsp.process(&[f32::NAN]).iter().all(|x| *x == 0.));
        assert_eq!(dsp.process(&[1.]), [0.]);
    }
    #[test]
    fn rejects_cycles_untrusted_plugins_and_invalid_control() {
        let mut fx = example();
        fx.definition.edges[0].from = ["voice_fx".into(), "0".into()];
        assert!(fx.compile().is_err());
        let mut fx = example();
        fx.definition.nodes[1].plugin = Some("/tmp/test.clap".into());
        assert!(fx.compile().is_err());
        let mut fx = example();
        fx.values.insert("pitch".into(), 13.);
        assert!(fx.compile().is_err());
        let mut fx = example();
        fx.definition.edges[0].to[1] = "other".into();
        assert!(fx.compile().is_err());
    }
    #[test]
    fn retained_cost_counts_storage_and_voice_slots_once() {
        let cost = Cost::used((256, 4), (64, 2));
        let (mut samples, mut voices) = (192, 1);
        assert!(cost.reserve(&mut samples, &mut voices).is_err());
        assert_eq!((samples, voices), (192, 1));
        voices = 2;
        cost.reserve(&mut samples, &mut voices).unwrap();
        assert_eq!((samples, voices), (0, 0));
        assert!(cost.reserve(&mut samples, &mut voices).is_err());
    }
    #[test]
    fn failing_processor_cannot_leak_a_dry_block() {
        struct Fail;
        impl Voice for Fail {
            fn render(&mut self, _samples: &mut [f32], _values: &[u8; 8]) -> bool {
                false
            }
        }
        let mut dsp = Prepared::prepare(example().compile().unwrap(), 15, &mut 1000, || {
            Ok(Box::new(Fail))
        })
        .unwrap();
        assert_eq!(dsp.process(&[0.75; 15]), [0.; 15]);
        assert_eq!(dsp.process(&[0.25; 3]), [0.; 3]);
    }
    #[test]
    fn stereo_uses_only_first_channel_and_preserves_dry_width() {
        let mut fx = example();
        let d = &mut fx.definition;
        d.nodes.truncate(1);
        d.edges.remove(1);
        d.edges[1].from = ["trim".into(), "out".into()];
        d.controls.clear();
        let routes = [Some(&fx), None, Some(&fx)];
        // Two mono DSP blocks + one extraction + one stereo return.
        let mut budget = 10;
        assert!(Bank::prepare(routes.into_iter(), 2, 2, &mut 9, &mut 0).is_err());
        assert!(Bank::prepare(routes.into_iter(), 2, usize::MAX, &mut budget, &mut 0).is_err());
        let mut bank = Bank::prepare(routes.into_iter(), 2, 2, &mut budget, &mut 0)
            .unwrap()
            .unwrap();
        assert_eq!(budget, 0);
        assert!(bank.matches(3, 2));
        assert_eq!(bank.block_samples, 4);
        let input = [1., 0.8, -1., 0.25, 0.5, 0.75];
        let gain = 10f32.powf(-3. / 20.);
        for src in input.chunks(bank.block_samples) {
            bank.render(src);
            assert_eq!(bank.output(1, src), src);
            assert!(std::ptr::eq(bank.output(0, src), bank.output(2, src)));
            for (wet, dry) in bank
                .output(0, src)
                .as_chunks::<2>()
                .0
                .iter()
                .zip(src.as_chunks::<2>().0)
            {
                assert_eq!(*wet, [dry[0] * gain, 0.]);
            }
        }
        let src = [1., f32::NAN];
        bank.render(&src);
        assert_eq!(bank.output(0, &src), [gain, 0.]);
        let failed = bank.failed.clone();
        assert!(!failed.load(std::sync::atomic::Ordering::Acquire));
        let src = [f32::INFINITY, 1.];
        bank.render(&src);
        assert!(failed.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(bank.output(0, &src), [0., 0.]);
        assert_eq!(bank.output(1, &src), src);
        bank.render(&input[..4]);
        assert_eq!(bank.output(2, &input[..4]), [0.; 4]);
    }
    #[test]
    fn nested_groups_flatten_and_share() {
        let mut fx = example();
        let d = &mut fx.definition;
        d.nodes.truncate(1);
        d.edges.remove(1);
        d.edges[1].from = ["trim".into(), "out".into()];
        d.controls.clear();
        let mut outer = fx.clone();
        let n = &mut outer.definition.nodes[0];
        n.builtin = None;
        n.gain_db = None;
        n.composite = Some(Box::new(fx.definition));
        outer.definition.edges[0].to[1] = "mic".into();
        outer.definition.edges[1].from[1] = "wet".into();
        let plan = outer.compile().unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.latency, 0);
        let mut bank = Bank::prepare(
            [Some(&outer), None, Some(&outer)].into_iter(),
            15,
            1,
            &mut 100,
            &mut 0,
        )
        .unwrap()
        .unwrap();
        assert!(bank.matches(3, 1));
        assert!(!bank.matches(2, 1));
        assert!(!bank.matches(3, 2));
        assert_eq!(bank.processors.len(), 1);
        bank.render(&[1.]);
        assert_eq!(bank.output(0, &[1.]), [10f32.powf(-3. / 20.)]);
        assert!(std::ptr::eq(bank.output(0, &[1.]), bank.output(2, &[1.])));
        assert_eq!(bank.output(1, &[1.]), [1.]);
    }
}
