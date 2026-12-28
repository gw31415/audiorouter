#!/usr/bin/env python3
"""Aggregate the synthetic hardware test log without averaging percentiles."""
from ast import literal_eval
from collections import Counter
import json
import math
import pathlib
import re
import sys


def summary(path):
    groups = {}
    pending = {}
    previous = 0.0
    for line in path.read_text().splitlines():
        if "driver=" in line:
            previous = 0.0
        elif line.startswith("timing="):
            header, bins = line.split(" hist_us=")
            fields = dict(part.split("=") for part in header.split())
            pending[fields["timing"]] = (fields, literal_eval(bins))
        elif line.startswith("elapsed="):
            elapsed, inline, blocks, silent, errors, dropped, starved, trimmed, warmup = re.fullmatch(
                r"elapsed=([\d.]+) inline=(\w+) blocks=(\d+) silent_or_fallback=(\d+) "
                r"errors=(\d+) dropped_starved_trimmed=\((\d+), (\d+), (\d+)\) warmup=(\w+)", line
            ).groups()
            key = "startup" if warmup == "true" else "steady"
            group = groups.setdefault(key, {"total": Counter()})
            group["total"].update(
                seconds=float(elapsed) - previous,
                blocks=int(blocks),
                silent_or_fallback=int(silent),
                errors=int(errors),
                dropped_frames=int(dropped),
                starved_frames=int(starved),
                trimmed_frames=int(trimmed),
                offline_checks=int(inline != "true"),
            )
            previous = float(elapsed)
            for side in ["input", "output"]:
                fields, histogram = pending.pop(side)
                stats = group.setdefault(
                    side, {"hist": Counter(), "max_ns": 0, "late": 0, "periods": set()}
                )
                stats["periods"].add(int(fields["period"]))
                stats["hist"].update(dict(histogram))
                stats["late"] += int(fields["late"])
                stats["max_ns"] = max(stats["max_ns"], int(fields["max_ns"]))
    for group in groups.values():
        group["total"]["seconds"] = round(group["total"]["seconds"], 3)
        for side in ["input", "output"]:
            stats = group[side]
            stats["periods"] = sorted(stats["periods"])
            hist = stats.pop("hist")
            stats["count"] = sum(hist.values())
            for pct in [50, 95, 99]:
                remaining = math.ceil(stats["count"] * pct / 100)
                for bound, count in sorted(hist.items()):
                    remaining -= count
                    if remaining <= 0:
                        stats[f"p{pct}_us"] = bound if bound < 4095 else ">=4095"
                        break
    return groups


if __name__ == "__main__":
    print(json.dumps({name: summary(pathlib.Path(name)) for name in sys.argv[1:]}, indent=2))
