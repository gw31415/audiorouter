#!/usr/bin/env python3
"""macOS only. Requires the installed driver and cargo build --release.

Run scripts/test-live-loopback.py [cycles]. Opens only the three test UIDs.
All routing and virtual device edits use the resident IPC API.
"""
import ctypes
import os
from pathlib import Path
from live_session import Session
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
    names = [f"AR-{uuid.uuid4().hex[:16]}-{letter}" for letter in "ABC"]
    uids = [b""] * 3
    session = Session(ROUTER, directory)

    def publish(count):
        for i, name in enumerate(names[:count]):
            if name not in session.devices:
                uids[i] = session.create(name)
        source = session.devices[names[0]]
        routes = []
        for name in names[1:count]:
            target = session.devices[name]
            session.call("policy.grant", **{"from": source, "to": target})
            routes.append({"from": source, "to": target, "from_channels": [1, 2],
                           "to_channels": [1, 2]})
        session.call("graph.apply", graph={"engine": {"sample_rate": 48000,
                                                        "buffer_size": PERIOD}, "routes": routes})
        for name in names[count:]:
            if name in session.devices:
                session.remove(name)

    def check():
        session.call("service.status")

    def wait_devices(count):
        deadline = time.monotonic() + 8
        while True:
            check()
            ids = [probe.find_uid(uid) if uid else 0 for uid in uids]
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

    print(f"test devices {names}", flush=True)
    try:
        publish(2)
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
        session.close()
    if failures:
        sys.exit("failure: " + ", ".join(failures))
    print("live loopback passed")


with tempfile.TemporaryDirectory(dir="/tmp", prefix="ar-live-") as tmp:
    run(Path(tmp).resolve())
