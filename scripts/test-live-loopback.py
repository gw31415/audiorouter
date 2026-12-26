#!/usr/bin/env python3
"""macOS only. Requires the installed driver and cargo build --release.

Run scripts/test-live-loopback.py [cycles]. Opens only the three test UIDs.
AR_TEST_VERBOSE=1 logs the engine's negotiated stream sizes.
"""
import ctypes
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import uuid

HERE = Path(__file__).resolve().parent
ROUTER = HERE.parent / "target/release/audiorouter"
PERIOD = int(os.environ.get("AR_TEST_FRAMES", 128))
CYCLES = int(sys.argv[1]) if len(sys.argv) > 1 else 3
if CYCLES < 1:
    sys.exit("cycles must be positive")


def run(directory):
    library = directory / "probe.dylib"
    subprocess.run(["xcrun", "clang", "-std=c11", "-O2", "-dynamiclib",
                    str(Path(__file__).with_suffix(".c")), "-framework", "CoreAudio",
                    "-framework", "CoreFoundation", "-o", str(library)], check=True)
    probe = ctypes.CDLL(str(library))
    probe.find_uid.restype = ctypes.c_uint
    config = directory / "live.toml"
    owner = 0xcbf29ce484222325
    for byte in os.fsencode(config):
        owner = ((owner ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    names = [f"AR-{uuid.uuid4().hex[:16]}-{letter}" for letter in "ABC"]
    uids = [f"dev.amas.audiorouter.{owner:016x}.{n}".encode() for n in names]

    def publish(count):
        text = f"[engine]\nsample_rate = 48000\nbuffer_size = {PERIOD}\n"
        for name in names[:count]:
            text += f'[[virtual_devices]]\nname = "{name}"\nchannels = 2\n'
        for name in names[1:count]:
            text += (f'[[routes]]\nfrom = "{names[0]}"\nto = "{name}"\n'
                     'from_channels = [1, 2]\nto_channels = [1, 2]\n')
        temp = directory / "pending"
        temp.write_text(text)
        temp.replace(config)

    def spawn():
        verbose = os.environ.get("AR_TEST_VERBOSE") == "1"
        args = [ROUTER, "--config", config, "run"]
        if verbose:
            args.insert(1, "-v")
        return subprocess.Popen(args, stdin=subprocess.DEVNULL,
                                stdout=None if verbose else subprocess.DEVNULL)

    def check():
        if router.poll() is not None:
            raise RuntimeError(f"router exited unexpectedly ({router.returncode})")

    def wait_devices(count):
        deadline = time.monotonic() + 8
        while True:
            check()
            ids = [probe.find_uid(uid) for uid in uids]
            if all(ids[:count]) and not any(ids[count:]):
                print(f"visible device IDs {ids}", flush=True)
                return ids
            if time.monotonic() > deadline:
                raise RuntimeError(f"expected {count} devices, got IDs {ids}")
            time.sleep(.05)

    def counts(index):
        values = (ctypes.c_uint * 4)()
        probe.counts(index, values)
        return tuple(values)

    def start(index, device):
        bounds = (ctypes.c_double * 2)()
        status = probe.buffer_range(device, bounds)
        if status:
            raise RuntimeError(f"buffer range for {names[index]} failed ({status})")
        if not bounds[0] <= PERIOD <= bounds[1]:
            raise RuntimeError(f"{names[index]} requested {PERIOD} frames outside "
                               f"HAL range {bounds[0]:g}..{bounds[1]:g}")
        status = probe.start_stream(index, device)
        if status:
            raise RuntimeError(f"start {names[index]} failed ({status})")
        deadline = time.monotonic() + 5
        while True:
            check()
            frames, silent, _, corrupt = counts(index)
            if frames - silent - corrupt >= 4800:
                return
            if time.monotonic() > deadline:
                raise RuntimeError(f"no ramp on {names[index]} {counts(index)}")
            time.sleep(.025)

    failures = []

    def measure(label, index, before):
        check()
        frames, silent, jumps, corrupt = [a - b for a, b in zip(counts(index), before)]
        print(f"{label}: frames={frames} silent={silent} jumps={jumps} corrupt={corrupt}",
              flush=True)
        if frames < 4800 or silent or jumps or corrupt:
            failures.append(label)

    print(f"config {config}, test devices {names}", flush=True)
    publish(2)
    router = spawn()
    try:
        original = wait_devices(2)
        start(0, original[0])
        start(1, original[1])
        time.sleep(.5)
        baseline = counts(1)
        time.sleep(2)
        measure("control A→B", 1, baseline)
        for cycle in range(1, CYCLES + 1):
            before = counts(1)
            publish(3)
            added = wait_devices(3)
            if added[:2] != original[:2]:
                raise RuntimeError("adding C replaced A or B")
            start(2, added[2])
            fanout = counts(2)
            time.sleep(.5)
            measure(f"{cycle} shared A→C", 2, fanout)
            measure(f"{cycle} add C, A→B", 1, before)
            before = counts(1)
            if probe.stop_stream(2):
                raise RuntimeError("failed to stop C")
            publish(2)
            if wait_devices(2) != original:
                raise RuntimeError("removing C replaced A or B")
            time.sleep(.5)
            measure(f"{cycle} remove C, A→B", 1, before)
    finally:
        for index in reversed(range(3)):
            if probe.stop_stream(index):
                failures.append(f"stop {names[index]}")
        publish(0)
        try:
            if router.poll() is not None:
                router = spawn()
                time.sleep(.5)
            wait_devices(0)
        finally:
            if router.poll() is None:
                router.send_signal(signal.SIGINT)
            try:
                router.wait(timeout=5)
            except subprocess.TimeoutExpired:
                router.kill()
                router.wait()
            if router.returncode:
                failures.append(f"shutdown ({router.returncode})")
    if failures:
        sys.exit("failure: " + ", ".join(failures))
    print("live loopback passed")


with tempfile.TemporaryDirectory(prefix="audiorouter-live-") as tmp:
    run(Path(tmp).resolve())
