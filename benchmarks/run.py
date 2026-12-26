#!/usr/bin/env python3
"""NEXA benchmark runner.

Builds every benchmark for the targets that support it, verifies all
targets print identical output, then times repeated runs and reports
median/min milliseconds. VM times come from `nexac bench` (compile
once, in-process runs, so they exclude process startup); native/C/Rust
times are whole-process wall time. That asymmetry is documented in
docs/benchmarks.md and matters most for the startup row.

Usage: python3 benchmarks/run.py [--runs N] [--json out.json]
Requires: cargo build --release (target/release/nexac), clang, rustc.
"""
import argparse
import json
import platform
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NEXAC = ROOT / "target" / "release" / "nexac"

# name -> targets; ffi is native-only by design (VM refuses FFI).
BENCHES = ["fib", "sieve", "strings", "sort", "channel", "ffi", "startup"]
C_BENCHES = ["fib", "sieve"]
RUST_BENCHES = ["fib", "sieve"]


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def time_process(cmd, runs):
    outputs = set()
    times = []
    for _ in range(runs + 1):  # first run is warmup
        start = time.perf_counter()
        proc = run(cmd)
        elapsed = (time.perf_counter() - start) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(f"{cmd} failed: {proc.stderr.strip()}")
        outputs.add(proc.stdout.strip())
        times.append(elapsed)
    times = times[1:]
    return {"median_ms": statistics.median(times), "min_ms": min(times),
            "output": outputs.pop() if len(outputs) == 1 else sorted(outputs)}


def time_vm(source, runs):
    proc = run([str(NEXAC), "bench", "--runs", str(runs), str(source)])
    if proc.returncode != 0:
        raise RuntimeError(f"nexac bench {source} failed: {proc.stderr.strip()}")
    median = float(re.search(r"median:\s+([\d.]+) ms", proc.stdout).group(1))
    minimum = float(re.search(r"min:\s+([\d.]+) ms", proc.stdout).group(1))
    out = run([str(NEXAC), "run", str(source)])
    return {"median_ms": median, "min_ms": minimum, "output": out.stdout.strip()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if not NEXAC.exists():
        sys.exit("target/release/nexac missing; run: cargo build --release")

    results = {}
    with tempfile.TemporaryDirectory(prefix="nexa-bench-") as tmp:
        tmp = Path(tmp)
        for name in BENCHES:
            source = ROOT / "benchmarks" / "nexa" / f"{name}.nx"
            entry = {}
            if name != "ffi":
                entry["vm"] = time_vm(source, args.runs)
            native = tmp / f"{name}-native"
            proc = run([str(NEXAC), "build", "--target", "native",
                        "-o", str(native), str(source)])
            if proc.returncode != 0:
                raise RuntimeError(f"native build {name}: {proc.stderr.strip()}")
            entry["native"] = time_process([str(native)], args.runs)
            if name in C_BENCHES:
                exe = tmp / f"{name}-c"
                run(["clang", "-O2", "-o", str(exe),
                     str(ROOT / "benchmarks" / "c" / f"{name}.c")], check=True)
                entry["c"] = time_process([str(exe)], args.runs)
            if name in RUST_BENCHES:
                exe = tmp / f"{name}-rust"
                run(["rustc", "-O", "-o", str(exe),
                     str(ROOT / "benchmarks" / "rust" / f"{name}.rs")], check=True)
                entry["rust"] = time_process([str(exe)], args.runs)
            outputs = {v["output"] for v in entry.values()}
            if len(outputs) != 1:
                raise RuntimeError(f"{name}: output mismatch across targets: {outputs}")
            entry["output"] = outputs.pop()
            results[name] = entry
            print(f"{name}: output={entry['output']!r} " + " ".join(
                f"{t}={entry[t]['median_ms']:.2f}ms"
                for t in ("vm", "native", "c", "rust") if t in entry))

    meta = {
        "machine": platform.machine(),
        "system": platform.platform(),
        "cpu": cpu_name(),
        "nexac": run([str(NEXAC), "version"]).stdout.strip(),
        "clang": run(["clang", "--version"]).stdout.splitlines()[0],
        "rustc": run(["rustc", "--version"]).stdout.strip(),
        "runs": args.runs,
    }
    if args.json:
        args.json.write_text(json.dumps({"meta": meta, "results": results}, indent=2))
        print(f"wrote {args.json}")


def cpu_name():
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


if __name__ == "__main__":
    main()
