#!/usr/bin/env python3
"""Trace the synthetic desktop workloads, using private Xvfb and D-Bus sessions."""

import argparse
from collections import defaultdict
import csv
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="output directory for desktop.json and summary.csv")
    output = parser.parse_args().directory
    output.mkdir(parents=True, exist_ok=True)
    events = []
    summary = []
    for pid, fixture in enumerate(("control", "large", "messages"), 1):
        script = "messages" if fixture == "messages" else "control"
        env = dict(os.environ, HANDOVER_TRACE="1", TMPDIR="/tmp")
        env.pop("HANDOVER_TRACE_LARGE", None)
        if fixture == "large":
            env["HANDOVER_TRACE_LARGE"] = "1"
        print(f"Tracing {fixture}", flush=True)
        result = subprocess.run(
            [sys.executable, Path(__file__).with_name(f"test-handover-{script}.py")],
            env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        times = defaultdict(list)
        events.append(dict(name="process_name", ph="M", pid=pid, tid=1, args=dict(name=fixture)))
        for line in result.stdout.splitlines():
            if not line.startswith("HO_TRACE "):
                if result.returncode:
                    print(line, file=sys.stderr)
                continue
            _, start, duration, name = line.strip().split(" ", 3)
            lane = 2 if name.startswith(("wait ", "window to", "stress ")) else 1
            events.append(dict(name=name, ts=int(start), dur=int(duration), pid=pid, tid=lane,
                               ph="X", cat="fixture" if lane == 2 else "UI"))
            times[name].append(int(duration) / 1000)
        if result.returncode or not times:
            raise SystemExit(f"Trace failed for {fixture}")
        for name, samples in times.items():
            summary.append((fixture, name, len(samples), statistics.median(samples), max(samples)))
    (output / "desktop.json").write_text(json.dumps({"traceEvents": events}))
    with (output / "summary.csv").open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(("fixture", "operation", "samples", "median_ms", "max_ms"))
        writer.writerows(summary)


if __name__ == "__main__":
    main()
