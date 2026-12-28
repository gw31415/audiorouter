#!/usr/bin/env python3
"""Run once before removing the 0.8 AudioRouter HAL driver."""
import json
import os
import pathlib
import subprocess
import tempfile


def rpc(method):
    result = json.loads(subprocess.check_output(["audiorouter", "rpc", method, "--json"]))
    if not result["ok"]:
        raise SystemExit(result["error"])
    return result["data"]


def main():
    paths = rpc("config.paths")
    state = pathlib.Path(paths["state"])
    registry = state / "virtual-registry.json"
    if not registry.exists():
        return
    raw = registry.read_bytes()
    saved = json.loads(raw)
    if pathlib.Path(saved["published"]["root"]) != pathlib.Path(paths["root"]).resolve():
        raise SystemExit("registry belongs to another configuration")
    status = rpc("status")
    if status.get("virtual_restore_error"):
        raise SystemExit("virtual devices are not published")
    live = {d["uid"] for d in rpc("device.list")["all"]}
    devices = {d["id"]: d["uid"] for d in status["virtual_devices"]}
    if devices.keys() != saved["entries"].keys():
        raise SystemExit("registry and published mix IDs disagree")
    receipt = state / "preserved-mix-uids.json"
    keep = set(json.loads(receipt.read_bytes())) if receipt.exists() else set()
    for key, row in saved["entries"].items():
        token = bytes(row["uuid"]).hex()
        if len(token) != 32 or devices[key] not in live:
            raise SystemExit("missing live mix " + key)
        if devices[key] == "dev.amas.audiorouter." + token:
            keep.add(devices[key])
        elif devices[key] != "dev.amas.virtualmix." + token:
            raise SystemExit("unrecognized UID for " + key)
    if not keep:
        return
    with tempfile.NamedTemporaryFile(dir=state, delete=False) as file:
        file.write(json.dumps(sorted(keep)).encode())
        file.flush()
        os.fsync(file.fileno())
    if registry.read_bytes() != raw:
        os.unlink(file.name)
        raise SystemExit("registry changed during migration")
    os.replace(file.name, receipt)
    print("Preserved", len(keep), "mix UID(s) in", receipt)


if __name__ == "__main__":
    main()
