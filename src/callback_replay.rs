// Replays synthetic samples only. No device or service access.
#[test]
#[ignore = "offline callback replay and timing"]
fn period_replay() {
    use std::hint::black_box;
    use std::time::Instant;
    const PERIOD: usize = 15;
    for scenario in [
        "clean", "quiet", "zero", "speech", "burst", "faster", "slower", "stopped",
    ] {
        let (mut src, mut sinks) = streams(1);
        let dst = &mut sinks[0];
        let bank = MeterBank::empty();
        src.meters = StreamMeters::silent(&bank, 2);
        dst.meters = StreamMeters::silent(&bank, 2);
        dst.buffer_frames = PERIOD;
        let (producer, consumer) = HeapRb::<f32>::new(120).split();
        src.producers[0].producer = producer;
        dst.consumers[0].consumer = consumer;
        #[cfg(feature = "route-profile")]
        {
            let shared = route_profile::register(0, "sim", "out", false, 120);
            src.producers[0].input_frames = shared.clone();
            dst.consumers[0].input_frames = shared;
        }
        if matches!(scenario,"zero"|"burst"){dst.consumers[0].zero=Some(bank.zero_run());}
        let mut delay = [0_usize; 128];
        let mut timing = Vec::with_capacity(100000);
        let mut packed = 0u64;
        let mut mismatches = 0;
        let mut seq = 0;
        let mut latest = 0;
        let mut active = 0;
        for k in 1..=100000usize {
            let jitter = matches!(scenario, "quiet" | "zero" | "speech" | "burst");
            let missed = jitter && k % 1033 == 100;
            let caught_up = jitter && k % 1033 == 101;
            let mut out = [0.; 30];
            let count = if missed || scenario == "slower" && k % 20000 == 1000 {
                0
            } else if caught_up || scenario == "faster" && k % 20000 == 1000 {
                2
            } else {
                1
            };
            let begin = Instant::now();
            for _ in 0..count {
                seq += 1;
                let sample = match scenario {
                    "quiet" => 0.0002,
                    "zero" => 0.,
                    "burst" if seq % 3000 < 2900 => 0.,
                    _ => seq as f32 / 200000.,
                };
                let block = [sample; 30];
                #[cfg(feature = "route-profile")]
                src.profiled(PERIOD, 1_000_000_000 + seq * 312500, |s| {
                    s.process(black_box(&block))
                });
                #[cfg(not(feature = "route-profile"))]
                src.process(black_box(&block));
            }
            if scenario == "stopped" && (500..1040).contains(&k) {
                continue;
            }
            #[cfg(feature = "route-profile")]
            dst.profiled(PERIOD, 1_005_000_000 + k * 312500, |s| s.process(&mut out));
            #[cfg(not(feature = "route-profile"))]
            dst.process(&mut out);
            let elapsed = begin.elapsed().as_nanos() as u64;
            if k > 1000 {
                timing.push(elapsed);
            }
            for x in out {
                packed = packed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(x.to_bits() as u64);
            }
            if out[29] != 0. && scenario != "quiet" {
                active += 1;
                let stamp = (out[29] * 200000.).round() as usize;
                if stamp < latest {
                    mismatches += 1;
                }
                latest = stamp;
                delay[k.saturating_sub(stamp).min(127)] += 1;
            }
        }
        drop(sinks);
        println!("zero_run={:?}",bank.take_zero_counts());
        timing.sort_unstable();
        let q = |pct: usize| {
            let mut t = 0;
            delay
                .iter()
                .position(|n| {
                    t += n;
                    t * 100 >= pct * active
                })
                .unwrap_or(0)
        };
        println!(
            "scenario={scenario} counts={:?} p50/p95_lag_blocks={}/{} active={active} backwards={mismatches} checksum={packed} wall_ns={}/{}/{}",
            bank.take_route_counts(),
            q(50),
            q(95),
            timing[timing.len() / 2],
            timing[timing.len() * 95 / 100],
            timing[timing.len() * 99 / 100]
        );
    }
}

#[test]
fn stalled_sink_never_replays_stale_pcm_and_cannot_block_its_sibling() {
    let (mut input, mut outputs) = streams(2);
    let bank = MeterBank::empty();
    input.meters = StreamMeters::silent(&bank, 2);
    outputs[1].meters = StreamMeters::silent(&bank, 2);
    let mut out = [0.; 8];
    for _ in 0..12 {
        input.process(&[0.75; 8]);
        outputs[0].process(&mut out);
        assert_eq!(out, [0.75; 8]);
    }
    outputs[1].process(&mut out);
    assert_eq!(out, [0.; 8]);
    // The old ring was discarded at restart. Neither the missing block nor
    // the original eight failed writes are forgiven.
    assert_eq!(bank.take_route_counts(), (32, 4, 16));
    input.process(&[-0.5; 8]);
    outputs[0].process(&mut out);
    assert_eq!(out, [-0.5; 8]);
    outputs[1].process(&mut out);
    assert_eq!(
        out,
        [-0.125, -0.125, -0.25, -0.25, -0.375, -0.375, -0.5, -0.5]
    );
    assert_eq!(bank.take_route_counts(), (0, 0, 0));
}

#[test]
fn expired_generation_preserves_new_pcm_across_wrap_and_mid_block_revoke() {
    for lead in 0..10 {
        for interleaved in [false, true] {
            let (mut input, mut outputs) = streams(1);
            let output = &mut outputs[0];
            let mut out = [0.; 8];
            for _ in 0..lead {
                input.process(&[0.5; 8]);
                output.process(&mut out);
            }
            input.process(&[0.75; 8]);
            if interleaved {
                output.begin_block(4);
            }
            input.producers[0].expire();
            input.process(&[-0.5; 8]);
            input.process(&[-0.25; 8]);
            if interleaved {
                output.mix(&mut out);
            } else {
                output.process(&mut out);
            }
            assert_eq!(
                out,
                [-0.125, -0.125, -0.25, -0.25, -0.375, -0.375, -0.5, -0.5]
            );
            output.process(&mut out);
            assert_eq!(out, [-0.25; 8]);
        }
    }
}

#[test]
fn capture_silence_preserves_shortages_and_charges_retirement() {
for release in [false,true]{
let (mut src,mut sinks)=streams(1);
let dst=&mut sinks[0];
let bank=MeterBank::empty();
src.meters=StreamMeters::silent(&bank,2);
dst.meters=StreamMeters::silent(&bank,2);
dst.buffer_frames=15;
let (producer,consumer)=HeapRb::<f32>::new(120).split();
src.producers[0].producer=producer;
dst.consumers[0].consumer=consumer;
dst.consumers[0].zero=Some(bank.zero_run());
dst.consumers[0].surplus_blocks=1023;
src.process(&[0.;30]); src.process(&[0.;30]);
let mut out=[1.;30];dst.process(&mut out);
assert_eq!(out,[0.;30]);
assert_eq!(bank.take_route_counts(),(0,0,0));
assert_eq!(bank.take_zero_counts(),[15,0,0]);
if release {drop(sinks);assert_eq!(bank.take_zero_counts(),[0,0,15]);assert_eq!(bank.take_route_counts(),(0,0,15));}
else{out.fill(1.);dst.process(&mut out);assert_eq!(out,[0.;30]);assert_eq!(bank.take_zero_counts(),[0,15,0]);assert_eq!(bank.take_route_counts(),(0,15,0));src.process(&[1e-35;30]);dst.process(&mut out);assert_eq!(out,[1e-35;30]);}
}
}
