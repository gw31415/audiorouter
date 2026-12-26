#!/usr/bin/env python3
"""Compare HAL duplex sample lag on two idle virtual devices at 48 kHz.

Temporarily changes device buffer sizes, restores each after the trial.
Duplex skips the first 48,000 frames. Mixed trials check the first read too.
Mixed latency_us measures writer to reader callback entry per sample.
Dropped counts missing sequence IDs, including
gaps bounded by valid frames around silence/corruption. Repeated counts IDs
at or below the highest already observed. Lag is raw IOProc frame distance.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import tempfile
import time
import uuid


def parse_pair(text):
    try:
        w, r = map(int, text.split(":"))
        if 15 <= w <= 4096 and 15 <= r <= 4096:
            return w, r
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("use WRITE:READ with sizes from 15 to 4096")


def mixed_trial(args, binary, uid, w, r):
    # Core Audio assigns a client its own period. Use independent processes
    # with only the required direction enabled. Never touch the system defaults.
    devices = [(uid.decode(), "AudioRouter"), ("blackhole", "BlackHole")]
    if args.reverse:
        devices.reverse()
    saved = {dev: int(sp.check_output([binary, "idle", dev])) for dev, _ in devices}
    peers = []
    failed = False
    try:
        for role, frames, duration in [("writer", w, args.seconds + 2),
                                       ("reader", r, args.seconds)]:
            for tag, (dev, label) in enumerate(devices):
                clock = binary.parent / f"clock-{tag}"
                if role == "writer":
                    clock.unlink(missing_ok=True)
                env = dict(os.environ, MIXED_CLOCK=str(clock))
                p = sp.Popen([binary, role, dev, str(frames), str(duration), str(tag)],
                             stdout=sp.PIPE, text=True, env=env)
                peers.append((p, role, frames, label))
            if role == "writer":
                time.sleep(.55)
                if any(p.poll() is not None for p, *_ in peers):
                    raise RuntimeError("writer failed to start")
        for p, role, frames, label in reversed(peers):
            raw, _ = p.communicate(timeout=args.seconds + 6)
            if p.returncode:
                raise RuntimeError(f"{label} {role} exited {p.returncode}: {raw}")
            stats = json.loads(raw)
            print(json.dumps(dict(device=label, write=w, read=r, **stats)), flush=True)
            if stats["min_frames"] != frames or stats["max_frames"] != frames:
                failed = True
            if role == "reader" and (not stats["valid"] or stats["timed_frames"] != stats["valid"]):
                failed = True
            if any(stats.get(k) for k in ("silent", "corrupt", "dropped", "repeated",
                                         "missing_clock")):
                failed = True
    finally:
        for p, *_ in peers:
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(timeout=3)
                except sp.TimeoutExpired:
                    p.kill()
                    p.wait()
        time.sleep(.3)
        errors = []
        for dev, frames in saved.items():
            if sp.run([binary, "restore", dev, str(frames)], stdout=sp.DEVNULL).returncode:
                errors.append((dev, frames))
        if errors:
            raise RuntimeError(f"could not verify period restoration {errors}")
    return failed


def run(args, directory):
    binary = directory / "mixed"
    if args.mixed:
        sp.run(["xcrun", "clang", "-O3", "-std=c11", "-Wall", "-Werror",
                Path(__file__).with_name("bench-mixed-loopback.c"), "-framework", "CoreAudio",
                "-framework", "CoreFoundation", "-o", binary], check=True)
    lib = directory / "probe.dylib"
    sp.run(["xcrun", "clang", "-O3", "-std=c11", "-Wall", "-Werror", "-dynamiclib",
            Path(__file__).with_suffix(".c"), "-framework", "CoreAudio",
            "-framework", "CoreFoundation", "-o", lib], check=True)
    probe = ctypes.CDLL(str(lib))
    probe.find_uid.restype = ctypes.c_uint
    probe.begin.argtypes = [ctypes.c_char_p, ctypes.c_uint, ctypes.c_int]
    path = directory / "bench.toml"
    name = "AR-Bench-" + uuid.uuid4().hex[:12]
    owner = 0xcbf29ce484222325
    for byte in os.fsencode(path):
        owner = ((owner ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    uid = f"dev.amas.audiorouter.{owner:016x}.{name}".encode()

    def publish(enable):
        text = "[engine]\nsample_rate=48000\n"
        if enable:
            text += f'[[virtual_devices]]\nname="{name}"\nchannels=2\n'
            if args.no_low_latency:
                text += "low_latency=false\n"
        tmp = directory / "pending"
        tmp.write_text(text)
        tmp.replace(path)

    def spawn():
        return sp.Popen([args.router, "--config", path, "run"], stdin=sp.DEVNULL,
                        stdout=sp.DEVNULL, start_new_session=True)

    def wait_visible(want):
        deadline = time.monotonic() + 10
        while bool(probe.find_uid(uid)) != want:
            if router.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError(f"expected {name} visible={want} with router running")
            time.sleep(.05)

    def stop():
        if router.poll() is None:
            router.send_signal(signal.SIGINT)
        try:
            router.wait(timeout=6)
        except sp.TimeoutExpired:
            router.kill()
            router.wait()
            raise

    def interrupt(signum, frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGHUP, interrupt)
    print(f"{name} low_latency={not args.no_low_latency} config={path}", flush=True)
    publish(True)
    router = spawn()
    failures = []
    try:
        wait_visible(True)
        for w, r in args.mixed or []:
            if mixed_trial(args, binary, uid, w, r):
                failures.append((w, r))
        for frames in ([] if args.mixed else args.frames):
            print(f"48 kHz stereo, {frames} frames, {args.seconds}s including 1s warm-up", flush=True)
            started = False
            try:
                status = probe.begin(uid, frames, args.reverse)
                if status:
                    raise RuntimeError(f"setup failed ({status})")
                started = True
                time.sleep(args.seconds)
            finally:
                status = probe.finish(started)
                if status < 0:
                    raise RuntimeError("failed stopping IO or restoring period")
                if status:
                    failures.append(frames)
            time.sleep(.5)
    finally:
        signal.signal(signal.SIGINT, lambda *_: None)
        signal.signal(signal.SIGTERM, lambda *_: None)
        signal.signal(signal.SIGHUP, lambda *_: None)
        # Reconcile the empty configuration on startup even if the file
        # watcher missed a rename while Core Audio was reconfiguring.
        publish(False)
        stop()
        if probe.find_uid(uid):
            router = spawn()
            try:
                wait_visible(False)
            finally:
                stop()
    if failures:
        raise SystemExit(f"sample or buffer errors at {failures}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--router", type=Path,
                        default=Path(__file__).resolve().parents[1] / "target/release/audiorouter")
    sizes = parser.add_mutually_exclusive_group()
    sizes.add_argument("--mixed", type=parse_pair, nargs="+", metavar="WRITE:READ",
                       help="use separate writer and reader processes, e.g. 15:512 512:15")
    sizes.add_argument("--frames", type=int, nargs="+", default=[512, 128, 64, 15])
    parser.add_argument("--seconds", type=int, default=5)
    parser.add_argument("--no-low-latency", action="store_true")
    parser.add_argument("--reverse", action="store_true", help="start BlackHole first")
    args = parser.parse_args()
    if not 3 <= args.seconds <= 120 or not all(1 <= n <= 512 for n in args.frames):
        parser.error("use 3..120 seconds and 1..512 frames")
    with tempfile.TemporaryDirectory(prefix="ar-bench-") as tmp:
        run(args, Path(tmp).resolve())
