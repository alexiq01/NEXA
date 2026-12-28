#!/usr/bin/env python3
"""NEXA benchmark runner.

Builds every benchmark for the targets that support it, verifies all
targets print identical output, then times repeated runs and reports
median/min/max milliseconds. VM times come from `nexac bench`
(compile once, in-process runs, so they exclude process startup);
native/C/Rust times are whole-process wall time. That asymmetry is
documented in docs/benchmarks.md and matters most for the startup row.

Usage:
  python3 benchmarks/run.py [--runs N] [--only a,b] [--json out.json]
  python3 benchmarks/run.py --all [--json out.json]

--all additionally measures compile times (nexac check/build of
examples/hello.nx and examples/web_app/main.nx), binary/WASM sizes,
and std::web requests/sec on loopback (native 1 vs 4 workers,
sequential vs concurrent clients, plus a short VM run). Each extra
section can also be selected on its own: --compile-time, --sizes,
--web. Extra sections imply no core benchmarks unless --core is given
or no section flag is present at all.

Requires: cargo build --release (target/release/nexac), clang, rustc.
"""
import argparse
import http.client
import json
import os
import platform
import re
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NEXAC = ROOT / "target" / "release" / "nexac"

# ffi is native-only by design (VM refuses FFI). web_server serves
# forever, so it is only used by the --web section, never timed here.
BENCHES = ["fib", "sieve", "strings", "sort", "channel", "ffi",
           "startup", "closure_fib", "dyn_dispatch", "static_dispatch",
           "generic_dispatch", "async_spawn", "async_group"]
C_BENCHES = ["fib", "sieve"]
RUST_BENCHES = ["fib", "sieve"]


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def spread(times):
    return {"median_ms": statistics.median(times), "min_ms": min(times),
            "max_ms": max(times),
            "mean_ms": statistics.fmean(times)}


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
    entry = spread(times[1:])
    entry["output"] = outputs.pop() if len(outputs) == 1 else sorted(outputs)
    return entry


def time_vm(source, runs):
    proc = run([str(NEXAC), "bench", "--runs", str(runs), str(source)])
    if proc.returncode != 0:
        raise RuntimeError(f"nexac bench {source} failed: {proc.stderr.strip()}")
    entry = {}
    for key in ("median", "min", "mean", "max"):
        match = re.search(rf"{key}:\s+([\d.]+) ms", proc.stdout)
        if match:
            entry[f"{key}_ms"] = float(match.group(1))
    out = run([str(NEXAC), "run", str(source)])
    entry["output"] = out.stdout.strip()
    return entry


def core_benches(runs, only, tmp):
    results = {}
    for name in BENCHES:
        if only and name not in only:
            continue
        source = ROOT / "benchmarks" / "nexa" / f"{name}.nx"
        entry = {}
        if name != "ffi":
            entry["vm"] = time_vm(source, runs)
        native = tmp / f"{name}-native"
        proc = run([str(NEXAC), "build", "--target", "native",
                    "-o", str(native), str(source)])
        if proc.returncode != 0:
            raise RuntimeError(f"native build {name}: {proc.stderr.strip()}")
        entry["native"] = time_process([str(native)], runs)
        entry["native_bytes"] = native.stat().st_size
        if name in C_BENCHES:
            exe = tmp / f"{name}-c"
            run(["clang", "-O2", "-o", str(exe),
                 str(ROOT / "benchmarks" / "c" / f"{name}.c")], check=True)
            entry["c"] = time_process([str(exe)], runs)
        if name in RUST_BENCHES:
            exe = tmp / f"{name}-rust"
            run(["rustc", "-O", "-o", str(exe),
                 str(ROOT / "benchmarks" / "rust" / f"{name}.rs")], check=True)
            entry["rust"] = time_process([str(exe)], runs)
        outputs = {v["output"] for k, v in entry.items()
                   if isinstance(v, dict)}
        if len(outputs) != 1:
            raise RuntimeError(f"{name}: output mismatch across targets: {outputs}")
        entry["output"] = outputs.pop()
        results[name] = entry
        def fmt(value):
            return f"{value:.2f}" if value >= 1 else f"{value:.3f}"
        print(f"{name}: output={entry['output']!r} " + " ".join(
            f"{t}={fmt(entry[t]['median_ms'])}ms"
            f"[{fmt(entry[t]['min_ms'])}..{fmt(entry[t]['max_ms'])}]"
            for t in ("vm", "native", "c", "rust") if t in entry), flush=True)
    return results


def time_command(cmd, runs):
    times = []
    for _ in range(runs + 1):  # first run is warmup
        start = time.perf_counter()
        proc = run(cmd, cwd=ROOT)
        times.append((time.perf_counter() - start) * 1000.0)
        if proc.returncode != 0:
            raise RuntimeError(f"{cmd} failed: {proc.stderr.strip()}")
    return spread(times[1:])


def compile_times(runs, tmp):
    hello = ROOT / "examples" / "hello.nx"
    web_app = ROOT / "examples" / "web_app" / "main.nx"
    cases = {
        "check hello": [str(NEXAC), "check", str(hello)],
        "build vm hello": [str(NEXAC), "build", "-o",
                           str(tmp / "hello.nxbc"), str(hello)],
        "build native hello": [str(NEXAC), "build", "--target", "native",
                               "-o", str(tmp / "hello-native"), str(hello)],
        "check web_app": [str(NEXAC), "check", str(web_app)],
        "build vm web_app": [str(NEXAC), "build", "-o",
                             str(tmp / "web_app.nxbc"), str(web_app)],
        "build native web_app": [str(NEXAC), "build", "--target", "native",
                                 "-o", str(tmp / "web_app-native"),
                                 str(web_app)],
    }
    results = {}
    for label, cmd in cases.items():
        results[label] = time_command(cmd, runs)
        r = results[label]
        print(f"compile {label}: median={r['median_ms']:.1f}ms "
              f"[{r['min_ms']:.1f}..{r['max_ms']:.1f}]", flush=True)
    for label, path in (("hello.nxbc", tmp / "hello.nxbc"),
                        ("hello native", tmp / "hello-native"),
                        ("web_app.nxbc", tmp / "web_app.nxbc"),
                        ("web_app native", tmp / "web_app-native")):
        if path.exists():
            results[f"size {label}"] = {"bytes": path.stat().st_size}
            print(f"size {label}: {path.stat().st_size} bytes")
    return results


def sizes():
    paths = {
        "nexac": ROOT / "target" / "release" / "nexac",
        "nexa (REPL)": ROOT / "target" / "release" / "nexa",
        "studio nexa.wasm": ROOT / "studio" / "wasm" / "nexa.wasm",
        "studio nexa.js": ROOT / "studio" / "wasm" / "nexa.js",
    }
    results = {}
    for label, path in paths.items():
        if path.exists():
            results[label] = {"bytes": path.stat().st_size,
                              "path": str(path.relative_to(ROOT))}
            print(f"size {label}: {path.stat().st_size} bytes "
                  f"({path.relative_to(ROOT)})")
        else:
            results[label] = {"bytes": None,
                              "path": str(path.relative_to(ROOT))}
            print(f"size {label}: MISSING ({path.relative_to(ROOT)})")
    return results


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_port(port, proc, timeout=15.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return True
        except OSError:
            time.sleep(0.05)
    return False


def http_load(port, total, threads):
    """Keep-alive GET /api/ping load; returns (ok, errors, seconds)."""
    per = total // threads
    done = [0] * threads
    errors = [0] * threads

    def worker(idx):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        for _ in range(per):
            try:
                conn.request("GET", "/api/ping")
                resp = conn.getresponse()
                body = resp.read()
                if resp.status == 200 and b'"ok"' in body:
                    done[idx] += 1
                else:
                    errors[idx] += 1
            except Exception:
                errors[idx] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port,
                                                  timeout=10)
        conn.close()

    pool = [threading.Thread(target=worker, args=(i,))
            for i in range(threads)]
    start = time.perf_counter()
    for thread in pool:
        thread.start()
    for thread in pool:
        thread.join()
    return sum(done), sum(errors), time.perf_counter() - start


def web_benches(trials, tmp):
    source = ROOT / "benchmarks" / "nexa" / "web_server.nx"
    native = tmp / "web_server-native"
    proc = run([str(NEXAC), "build", "--target", "native",
                "-o", str(native), str(source)])
    if proc.returncode != 0:
        raise RuntimeError(f"native build web_server: {proc.stderr.strip()}")
    loads = [("sequential 1 client x2000", 2000, 1),
             ("concurrent 8 clients x8000", 8000, 8)]
    configs = {
        "native workers=1": [str(native)],
        "native workers=4": [str(native)],
        # The VM has a 100M instruction budget per process, so a VM
        # server dies after a few thousand requests; keep its load
        # short and record errors instead of hiding them.
        "vm workers=4": [str(NEXAC), "run", str(source), "--"],
    }
    workers = {"native workers=1": "1", "native workers=4": "4",
               "vm workers=4": "4"}
    results = {}
    for label, cmd in configs.items():
        config_loads = loads if label.startswith("native") else [
            ("sequential 1 client x1000", 1000, 1)]
        per_trial = [web_trial_workers(cmd, workers[label], config_loads)
                     for _ in range(trials)]
        entry = {}
        if name != "ffi":
            entry["vm"] = time_vm(source, runs)
        native = tmp / f"{name}-native"
        proc = run([str(NEXAC), "build", "--target", "native",
                    "-o", str(native), str(source)])
        if proc.returncode != 0:
            raise RuntimeError(f"native build {name}: {proc.stderr.strip()}")
        entry["native"] = time_process([str(native)], runs)
        entry["native_bytes"] = native.stat().st_size
        if name in C_BENCHES:
            exe = tmp / f"{name}-c"
            run(["clang", "-O2", "-o", str(exe),
                 str(ROOT / "benchmarks" / "c" / f"{name}.c")], check=True)
            entry["c"] = time_process([str(exe)], runs)
        if name in RUST_BENCHES:
            exe = tmp / f"{name}-rust"
            run(["rustc", "-O", "-o", str(exe),
                 str(ROOT / "benchmarks" / "rust" / f"{name}.rs")], check=True)
            entry["rust"] = time_process([str(exe)], runs)
        outputs = {v["output"] for k, v in entry.items()
                   if isinstance(v, dict)}
        if len(outputs) != 1:
            raise RuntimeError(f"{name}: output mismatch across targets: {outputs}")
        entry["output"] = outputs.pop()
        results[name] = entry
        def fmt(value):
            return f"{value:.2f}" if value >= 1 else f"{value:.3f}"
        print(f"{name}: output={entry['output']!r} " + " ".join(
            f"{t}={fmt(entry[t]['median_ms'])}ms"
            f"[{fmt(entry[t]['min_ms'])}..{fmt(entry[t]['max_ms'])}]"
            for t in ("vm", "native", "c", "rust") if t in entry), flush=True)
    return results


def time_command(cmd, runs):
    times = []
    for _ in range(runs + 1):  # first run is warmup
        start = time.perf_counter()
        proc = run(cmd, cwd=ROOT)
        times.append((time.perf_counter() - start) * 1000.0)
        if proc.returncode != 0:
            raise RuntimeError(f"{cmd} failed: {proc.stderr.strip()}")
    return spread(times[1:])


def compile_times(runs, tmp):
    hello = ROOT / "examples" / "hello.nx"
    web_app = ROOT / "examples" / "web_app" / "main.nx"
    cases = {
        "check hello": [str(NEXAC), "check", str(hello)],
        "build vm hello": [str(NEXAC), "build", "-o",
                           str(tmp / "hello.nxbc"), str(hello)],
        "build native hello": [str(NEXAC), "build", "--target", "native",
                               "-o", str(tmp / "hello-native"), str(hello)],
        "check web_app": [str(NEXAC), "check", str(web_app)],
        "build vm web_app": [str(NEXAC), "build", "-o",
                             str(tmp / "web_app.nxbc"), str(web_app)],
        "build native web_app": [str(NEXAC), "build", "--target", "native",
                                 "-o", str(tmp / "web_app-native"),
                                 str(web_app)],
    }
    results = {}
    for label, cmd in cases.items():
        results[label] = time_command(cmd, runs)
        r = results[label]
        print(f"compile {label}: median={r['median_ms']:.1f}ms "
              f"[{r['min_ms']:.1f}..{r['max_ms']:.1f}]", flush=True)
    for label, path in (("hello.nxbc", tmp / "hello.nxbc"),
                        ("hello native", tmp / "hello-native"),
                        ("web_app.nxbc", tmp / "web_app.nxbc"),
                        ("web_app native", tmp / "web_app-native")):
        if path.exists():
            results[f"size {label}"] = {"bytes": path.stat().st_size}
            print(f"size {label}: {path.stat().st_size} bytes")
    return results


def sizes():
    paths = {
        "nexac": ROOT / "target" / "release" / "nexac",
        "nexa (REPL)": ROOT / "target" / "release" / "nexa",
        "studio nexa.wasm": ROOT / "studio" / "wasm" / "nexa.wasm",
        "studio nexa.js": ROOT / "studio" / "wasm" / "nexa.js",
    }
    results = {}
    for label, path in paths.items():
        if path.exists():
            results[label] = {"bytes": path.stat().st_size,
                              "path": str(path.relative_to(ROOT))}
            print(f"size {label}: {path.stat().st_size} bytes "
                  f"({path.relative_to(ROOT)})")
        else:
            results[label] = {"bytes": None,
                              "path": str(path.relative_to(ROOT))}
            print(f"size {label}: MISSING ({path.relative_to(ROOT)})")
    return results


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_port(port, proc, timeout=15.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return True
        except OSError:
            time.sleep(0.05)
    return False


def http_load(port, total, threads):
    """Keep-alive GET /api/ping load; returns (ok, errors, seconds)."""
    per = total // threads
    done = [0] * threads
    errors = [0] * threads

    def worker(idx):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        for _ in range(per):
            try:
                conn.request("GET", "/api/ping")
                resp = conn.getresponse()
                body = resp.read()
                if resp.status == 200 and b'"ok"' in body:
                    done[idx] += 1
                else:
                    errors[idx] += 1
            except Exception:
                errors[idx] += 1
                conn = http.client.HTTPConnection("127.0.0.1", port,
                                                  timeout=10)
        conn.close()

    pool = [threading.Thread(target=worker, args=(i,))
            for i in range(threads)]
    start = time.perf_counter()
    for thread in pool:
        thread.start()
    for thread in pool:
        thread.join()
    return sum(done), sum(errors), time.perf_counter() - start


def web_benches(trials, tmp):
    source = ROOT / "benchmarks" / "nexa" / "web_server.nx"
    native = tmp / "web_server-native"
    proc = run([str(NEXAC), "build", "--target", "native",
                "-o", str(native), str(source)])
    if proc.returncode != 0:
        raise RuntimeError(f"native build web_server: {proc.stderr.strip()}")
    loads = [("sequential 1 client x2000", 2000, 1),
             ("concurrent 8 clients x8000", 8000, 8)]
    configs = {
        "native workers=1": [str(native)],
        "native workers=4": [str(native)],
        # The VM has a 100M instruction budget per process, so a VM
        # server dies after a few thousand requests; keep its load
        # short and record errors instead of hiding them.
        "vm workers=4": [str(NEXAC), "run", str(source), "--"],
    }
    workers = {"native workers=1": "1", "native workers=4": "4",
               "vm workers=4": "4"}
    results = {}
    for label, cmd in configs.items():
        config_loads = loads if label.startswith("native") else [
            ("sequential 1 client x1000", 1000, 1)]
        per_trial = []
        for _ in range(trials):
            per_trial.append(web_trial([*cmd, workers[label]]
                                       if False else cmd, config_loads)
                             if False else None)
        # web_trial appends the port; workers must follow it, so the
        # command is rebuilt per trial inside web_trial_workers.
        per_trial = [web_trial_workers(cmd, workers[label], config_loads)
                     for _ in range(trials)]
        entry = {}
        for load_label, _, _ in config_loads:
            rps = [t[load_label]["rps"] for t in per_trial]
            entry[load_label] = {
                "median_rps": statistics.median(rps),
                "min_rps": min(rps), "max_rps": max(rps),
                "errors": sum(t[load_label]["errors"] for t in per_trial),
                "trials_rps": rps,
            }
            print(f"web {label} {load_label}: "
                  f"median={entry[load_label]['median_rps']:.0f} rps "
                  f"[{min(rps):.0f}..{max(rps):.0f}] "
                  f"errors={entry[load_label]['errors']}", flush=True)
        results[label] = entry
    return results


def web_trial_workers(cmd, workers, loads):
    """Start one server ([port, workers] args), run loads, kill it."""
    port = free_port()
    proc = subprocess.Popen([*cmd, str(port), workers], cwd=ROOT,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    try:
        if not wait_port(port, proc):
            out = proc.communicate(timeout=5)[0] if proc.poll() is not None else ""
            raise RuntimeError(f"web server did not start: {out.strip()}")
        http_load(port, 200, 1)  # warmup, not recorded
        results = {}
        for label, total, threads in loads:
            ok, errors, seconds = http_load(port, total, threads)
            results[label] = {"ok": ok, "errors": errors,
                              "seconds": seconds,
                              "rps": ok / seconds if seconds else 0.0}
        return results
    finally:
        proc.terminate()
        try:
            proc.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.communicate(timeout=5)


def cpu_name():
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--only", help="comma-separated core bench names")
    parser.add_argument("--core", action="store_true")
    parser.add_argument("--compile-time", action="store_true")
    parser.add_argument("--compile-runs", type=int, default=5)
    parser.add_argument("--sizes", action="store_true")
    parser.add_argument("--web", action="store_true")
    parser.add_argument("--web-trials", type=int, default=3)
    parser.add_argument("--all", action="store_true")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if not NEXAC.exists():
        sys.exit("target/release/nexac missing; run: cargo build --release")

    sections = {"core": args.core or args.all,
                "compile_time": args.compile_time or args.all,
                "sizes": args.sizes or args.all,
                "web": args.web or args.all}
    if not any(sections.values()):
        sections["core"] = True
    only = set(args.only.split(",")) if args.only else None

    payload = {"meta": {
        "machine": platform.machine(),
        "system": platform.platform(),
        "cpu": cpu_name(),
        "cpus_visible": os.cpu_count(),
        "nexac": run([str(NEXAC), "version"]).stdout.strip(),
        "clang": run(["clang", "--version"]).stdout.splitlines()[0],
        "rustc": run(["rustc", "--version"]).stdout.strip(),
        "runs": args.runs,
        "load_average": list(os.getloadavg()) if hasattr(os, "getloadavg") else None,
    }}
    with tempfile.TemporaryDirectory(prefix="nexa-bench-") as tmp:
        tmp = Path(tmp)
        if sections["core"]:
            payload["results"] = core_benches(args.runs, only, tmp)
        if sections["compile_time"]:
            payload["compile_time"] = compile_times(args.compile_runs, tmp)
        if sections["sizes"]:
            payload["sizes"] = sizes()
        if sections["web"]:
            payload["web"] = web_benches(args.web_trials, tmp)
    if args.json:
        args.json.write_text(json.dumps(payload, indent=2))
        print(f"wrote {args.json}")


if __name__ == "__main__":
    main()
