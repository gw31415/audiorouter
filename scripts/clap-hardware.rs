// Included in inline_monitor.rs only in the private hardware test build.
// No PCM from the input callback is inspected. Always clear the output.
pub(crate) fn hardware() {
    use cpal::traits::HostTrait;
    let frames: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let seconds: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    assert!((1..=4096).contains(&frames));
    let device = |uid: &str| {
        cpal::default_host()
            .devices()
            .unwrap()
            .find(|d| d.id().is_ok_and(|id| id.id() == uid))
            .unwrap()
    };
    let microphone = device("BuiltInMicrophoneDevice");
    let headphones = device("BuiltInHeadphoneOutputDevice");
    let driver = provider(device_id("Koe_UID").unwrap()).unwrap();
    let processor = inline_loader::load("Koe_UID", &driver, 48000, 1, frames as u32)
        .expect("verified CLAP effect required");
    assert!(matches!(processor, Processor::Clap(_)));
    assert_eq!(processor.latency_frames(), 88);
    assert_eq!(processor.selector(), u32::from_be_bytes(*b"ac01"));
    let bank = MeterBank::empty();
    bank.enable();
    let make_route = || {
        let (producer, consumer) = HeapRb::<f32>::new(8192).split();
        let input_frames = Arc::new(RoutePeriod::default());
        (
            RouteProducer {
                lost: 0,
                producer,
                input_frames: input_frames.clone(),
            },
            ConsumerEntry {
                consumer,
                channels: 1,
                input_frames,
                surplus_blocks: 0,
                zero: None,
                fade_in: false,
                digital_loopback: false,
                priming: false,
            },
        )
    };
    let (producer, consumer) = make_route();
    let (_silent, standby) = make_route();
    let gate = Arc::new(Gate::new(frames, 48000));
    let (mut tx, params) = HeapRb::<Parameters>::new(4).split();
    let mut publish = || {
        let mut v = Parameters::new(&[0, 0, 0, 0, 0, 0, 192, 63]); // 0, 1.5
        v.token = 1;
        let _ = tx.try_push(v);
    };
    publish();
    gate.allowed.store(1, Ordering::Release);
    let mut input = InputState {
        bank: None,
        requires_bank: false,
        taps: vec![Tap {
            processor,
            session: 0,
            warmup: 0,
            scratch: vec![0.; frames],
            channels: 1,
            incoming: vec![RouteMixMeta {
                leased: Default::default(),
                from_channels: vec![1],
                to_channels: vec![1],
                gain: 1.,
            }],
            outputs: vec![producer],
            params,
            current: Parameters::new(&[]),
            gate: gate.clone(),
            limiter: None,
        }],
        producers: vec![],
        channels: 1,
        meters: StreamMeters::silent(&bank, 1),
    };
    let mut output = OutputState {
        fx: None,
        alternates: vec![Alternate {
            index: 0,
            other: consumer,
            gate: gate.clone(),
            inline: false,
            standby_len: 0,
            idle_frames: 0,
        }],
        consumers: vec![standby],
        routes: vec![RouteMixMeta {
            leased: Default::default(),
            from_channels: vec![1, 1],
            to_channels: vec![1, 2],
            gain: 1.,
        }],
        channels: 2,
        meters: StreamMeters::silent(&bank, 2),
        limiter: None,
        buffer_frames: frames,
    };
    let config = |channels| StreamConfig {
        channels,
        sample_rate: 48000,
        buffer_size: cpal::BufferSize::Fixed(frames as u32),
    };
    let errors = Arc::new(AtomicUsize::new(0));
    let on_error = || {
        let e = errors.clone();
        move |_: cpal::Error| {
            e.fetch_add(1, Ordering::Relaxed);
        }
    };
    let source: Vec<f32> = (0..4800 + 8192)
        .map(|i| 0.2 * (i as f32 * std::f32::consts::TAU / 300.).sin())
        .collect();
    let mut index = 0;
    let failures = Arc::new(AtomicUsize::new(0));
    let lost = failures.clone();
    let blocks = Arc::new(AtomicUsize::new(0));
    let count = blocks.clone();
    struct Timing {
        buckets: Vec<AtomicUsize>,
        max: AtomicUsize,
        late: AtomicUsize,
        period: AtomicUsize,
    }
    impl Timing {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                buckets: (0..4096).map(|_| AtomicUsize::new(0)).collect(),
                max: 0.into(),
                late: 0.into(),
                period: 0.into(),
            })
        }
        fn record(&self, begin: Instant, frames: usize) {
            let ns = begin.elapsed().as_nanos() as usize;
            self.period.store(frames, Ordering::Relaxed);
            self.buckets[ns.div_ceil(1000).min(4095)].fetch_add(1, Ordering::Relaxed);
            self.max.fetch_max(ns, Ordering::Relaxed);
            if ns * 48000 > frames * 1_000_000_000 {
                self.late.fetch_add(1, Ordering::Relaxed);
            }
        }
        fn report(&self, name: &str) {
            let bins: Vec<_> = self
                .buckets
                .iter()
                .enumerate()
                .filter_map(|(i, b)| {
                    let n = b.swap(0, Ordering::Relaxed);
                    (n > 0).then_some((i, n))
                })
                .collect();
            println!(
                "timing={name} period={} late={} max_ns={} hist_us={:?}",
                self.period.load(Ordering::Relaxed),
                self.late.swap(0, Ordering::Relaxed),
                self.max.swap(0, Ordering::Relaxed),
                bins
            );
        }
    }
    let input_timer = Timing::new();
    let output_timer = Timing::new();
    let start_in = input_timer.clone();
    let start_out = output_timer.clone();
    let read = microphone
        .build_input_stream(
            config(1),
            move |d: &[f32], _: &InputCallbackInfo| {
                let begin = Instant::now();
                input.process(&source[index..index + d.len()]);
                start_in.record(begin, d.len());
                index = (index + d.len()) % 4800;
            },
            on_error(),
            None,
        )
        .unwrap();
    let play = headphones
        .build_output_stream(
            config(2),
            move |d: &mut [f32], _: &OutputCallbackInfo| {
                let begin = Instant::now();
                output.process(d);
                start_out.record(begin, d.len() / 2);
                count.fetch_add(1, Ordering::Relaxed);
                if !output.alternates[0].inline || !d.iter().any(|v| v.abs() > 1e-6) {
                    lost.fetch_add(1, Ordering::Relaxed);
                }
                d.fill(0.);
            },
            on_error(),
            None,
        )
        .unwrap();
    read.play().unwrap();
    play.play().unwrap();
    println!(
        "CLAP driver={driver} latency=88 requested={frames} input={} output={} duration={seconds}",
        read.buffer_size().unwrap(),
        play.buffer_size().unwrap()
    );
    let start = Instant::now();
    let mut target = Duration::from_secs(1);
    let mut warmup = true;
    let mut stop = Duration::MAX;
    loop {
        publish();
        std::thread::sleep(Duration::from_millis(40));
        assert!(!gate.failed.load(Ordering::Acquire));
        if start.elapsed() >= target {
            input_timer.report("input");
            output_timer.report("output");
            println!(
                "elapsed={:.3} inline={} blocks={} silent_or_fallback={} errors={} dropped_starved_trimmed={:?} warmup={warmup}",
                start.elapsed().as_secs_f64(),
                gate.live() && gate.selected.load(Ordering::Acquire) == 1,
                blocks.swap(0, Ordering::Relaxed),
                failures.swap(0, Ordering::Relaxed),
                errors.swap(0, Ordering::Relaxed),
                bank.take_route_counts(),
            );
            if warmup {
                stop = start.elapsed() + Duration::from_secs(seconds as u64);
                warmup = false;
            }
            if target == stop {
                break;
            }
            target = (target + Duration::from_secs(10)).min(stop);
        }
    }
    drop(play);
    drop(read);
}
