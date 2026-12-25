#!/usr/bin/env python3
"""Own benchmark runner and budget checker for Karya Code (Spec 27, D99).

Implements:
- Exact binomial 95% confidence interval for round-by-round paired % gains.
- Owner's 07:25 15% rule (8 rounds, random order, EVERY round >= 15% better).
- Quiet-computer guard (refuses active build/test processes; checks AC or >=50% battery).
- macOS 10-run measurement without Accessibility APIs (Trap C): start_to_window_ms (5 ms poll),
  start_to_ready_ms (first 2 s < 10% CPU of 1 core), memory_peak_mb, memory_30s_mb, idle_cpu_pct,
  download_bytes, installed_bytes.
- Budget verification against benchmarks/budgets.json (including 5 MB Mac download growth limit).
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Callable, Dict, List, Optional, Sequence, Tuple

BUSY_PROCESS_TOKENS = (
    "cargo",
    "rustc",
    "msbuild",
    "wix",
    "candle.exe",
    "light.exe",
    "cl.exe",
    "link.exe",
    "ninja",
    "cmake",
)


def binomial_trim(n: int) -> int:
    """Largest k >= 0 such that sum_{j=0}^{k} C(n, j) / 2^n <= 0.025 (exact two-sided 95% CI).

    Check values:
      - n in 6..8   => k = 0  (interval is [min, max])
      - n in 9..11  => k = 1  (drop 1 at each end)
      - n in 12..14 => k = 2  (drop 2 at each end)
    """
    if n < 6:
        raise ValueError("need at least 6 paired rounds for a 95% sign-test CI")
    denom = float(1 << n)
    best = 0
    tail = math.comb(n, 0) / denom
    for k in range(1, n // 2):
        tail += math.comb(n, k) / denom
        if tail <= 0.025:
            best = k
        else:
            break
    return best


def compare_rounds(
    old_vals: Sequence[float],
    new_vals: Sequence[float],
    min_gain_pct: float = 15.0,
) -> Dict[str, object]:
    """Compare paired lower-is-better measurements round by round."""
    if len(old_vals) != len(new_vals):
        raise ValueError(f"paired length mismatch: {len(old_vals)} != {len(new_vals)}")
    n = len(old_vals)
    if n < 6:
        return {
            "n": n,
            "verdict": "UNCLEAR",
            "reason": "fewer than 6 rounds",
            "gains_pct": [],
            "median_gain_pct": None,
            "ci_low_pct": None,
            "ci_high_pct": None,
            "all_rounds_pass": False,
        }

    gains: List[float] = []
    for old_v, new_v in zip(old_vals, new_vals):
        if old_v <= 0:
            raise ValueError(f"baseline value must be > 0, got {old_v}")
        gains.append(((old_v - new_v) / old_v) * 100.0)

    sorted_gains = sorted(gains)
    trim = binomial_trim(n)
    ci_low = sorted_gains[trim]
    ci_high = sorted_gains[n - 1 - trim]
    med = float(statistics.median(sorted_gains))
    all_pass = all(g >= min_gain_pct for g in gains)

    if all_pass and ci_low >= min_gain_pct:
        verdict = "AHEAD"
    elif ci_high <= -min_gain_pct:
        verdict = "BEHIND"
    elif ci_low >= min_gain_pct:
        verdict = "AHEAD_CI_ONLY"
    else:
        verdict = "UNCLEAR"

    return {
        "n": n,
        "trim": trim,
        "min_gain_pct": min_gain_pct,
        "gains_pct": [round(g, 3) for g in gains],
        "sorted_gains_pct": [round(g, 3) for g in sorted_gains],
        "median_gain_pct": round(med, 3),
        "ci_low_pct": round(ci_low, 3),
        "ci_high_pct": round(ci_high, 3),
        "all_rounds_pass": all_pass,
        "verdict": verdict,
    }


def find_busy_build_processes(ps_lines: Sequence[str]) -> List[str]:
    """Return matching active build/compiler lines that would pollute timings."""
    busy: List[str] = []
    for line in ps_lines:
        low = line.lower().strip()
        if not low:
            continue
        if "bench.py" in low or "test_bench.py" in low:
            continue
        tokens = re.split(r"[\s/\\]+", low)
        if any(tok in BUSY_PROCESS_TOKENS for tok in tokens):
            busy.append(line.strip())
    return busy


def check_mac_power(pmset_output: str, min_battery_pct: int = 50) -> Tuple[bool, str]:
    """AC is OK; battery >= 50% is OK with notice; < 50% or unreadable stops."""
    if re.search(r"AC Power", pmset_output, re.IGNORECASE):
        return True, "AC Power"
    m = re.search(r"(\d{1,3})%", pmset_output)
    if re.search(r"Battery Power", pmset_output, re.IGNORECASE) and m:
        pct = int(m.group(1))
        if pct >= min_battery_pct:
            return True, f"Battery {pct}% (>= {min_battery_pct}%)"
        return False, f"Battery {pct}% (< {min_battery_pct}%)"
    return False, "Unreadable power status"


def current_ps_lines() -> List[str]:
    out = subprocess.run(["ps", "-axo", "command="], capture_output=True, text=True, check=False).stdout
    return out.splitlines()


def wait_until_quiet(
    max_load: float = 3.0,
    wait_seconds: int = 60,
    ps_fn: Callable[[], Sequence[str]] = current_ps_lines,
) -> Dict[str, object]:
    """Refuse to measure while build processes run; wait briefly for load to settle."""
    busy = find_busy_build_processes(ps_fn())
    if busy:
        raise RuntimeError(f"computer is busy with build/test processes: {busy[:5]}")

    pmset_out = subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True, check=False).stdout
    ok_pwr, pwr_desc = check_mac_power(pmset_out)
    if not ok_pwr:
        raise RuntimeError(f"power check refused measurement: {pwr_desc}")

    deadline = time.time() + wait_seconds
    load1 = os.getloadavg()[0]
    while load1 > max_load and time.time() < deadline:
        busy = find_busy_build_processes(ps_fn())
        if busy:
            raise RuntimeError(f"build/test process started while waiting: {busy[:5]}")
        time.sleep(2.0)
        load1 = os.getloadavg()[0]
    return {"load1": round(load1, 2), "power": pwr_desc, "quiet": load1 <= max_load}


def _parse_mem_mb(raw: str) -> float:
    m = re.match(r"([\d.]+)([BKMG])", raw.strip())
    if not m:
        return 0.0
    val = float(m.group(1))
    unit = m.group(2)
    return val * {"B": 1 / 1048576, "K": 1 / 1024, "M": 1.0, "G": 1024.0}[unit]


def _parse_cpu_secs(raw: str) -> float:
    parts = raw.strip().split(":")
    total = 0.0
    for p in parts:
        total = total * 60.0 + float(p)
    return total


def _app_pids(app_path: str) -> List[str]:
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,command="], capture_output=True, text=True, check=False).stdout
    rows = [line.split(None, 2) for line in out.splitlines()]
    mine = {r[0] for r in rows if len(r) == 3 and r[2].startswith(app_path)}
    while True:
        more = {r[0] for r in rows if len(r) == 3 and r[1] in mine} - mine
        if not more:
            return sorted(mine)
        mine |= more


def _sample_mac_stats(pids: Sequence[str]) -> Tuple[float, float]:
    if not pids:
        return 0.0, 0.0
    pid_set = set(pids)
    out = subprocess.run(
        ["top", "-l", "1", "-stats", "pid,mem,time"],
        capture_output=True,
        text=True,
        check=False,
    ).stdout
    mem_mb = 0.0
    cpu_s = 0.0
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[0] in pid_set:
            mem_mb += _parse_mem_mb(parts[1])
            cpu_s += _parse_cpu_secs(parts[2])
    return mem_mb, cpu_s


def _close_mac_app(app_path: str) -> None:
    for sig in ("-TERM", "-KILL"):
        pids = _app_pids(app_path)
        if not pids:
            return
        subprocess.run(["kill", sig, *pids], stderr=subprocess.DEVNULL, check=False)
        for _ in range(40):
            if not _app_pids(app_path):
                return
            time.sleep(0.25)


def _dir_size_bytes(path: Path) -> int:
    total = 0
    for root, _, files in os.walk(path):
        for name in files:
            fp = Path(root) / name
            try:
                if not fp.is_symlink():
                    total += fp.stat().st_size
            except OSError:
                pass
    return total


def compile_mac_win_wait(out_bin: Path) -> Path:
    src = Path(__file__).with_name("mac_win_wait.c")
    subprocess.run(
        [
            "cc",
            "-O2",
            "-framework",
            "CoreGraphics",
            "-framework",
            "CoreFoundation",
            "-framework",
            "ApplicationServices",
            str(src),
            "-o",
            str(out_bin),
        ],
        check=True,
    )
    return out_bin


def measure_mac_once(
    app_path: str,
    win_wait_bin: Path,
    data_dir: Path,
    run_index: int,
    duration_s: float = 30.0,
) -> Dict[str, object]:
    _close_mac_app(app_path)
    time.sleep(1.5)
    load1 = round(os.getloadavg()[0], 2)
    waiter = subprocess.Popen([str(win_wait_bin), app_path, "40"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    t_launch = time.monotonic()
    subprocess.run(
        ["open", "-g", "-n", "--env", f"KS_CODE_DATA_DIR={data_dir}", app_path],
        check=True,
    )
    w_out, w_err = waiter.communicate(timeout=45)
    if waiter.returncode != 0:
        _close_mac_app(app_path)
        raise RuntimeError(f"window detector failed: {w_err.strip()}")
    start_ms_str, _pid = w_out.strip().split()[:2]
    start_ms = float(start_ms_str)

    samples: List[Tuple[float, float, float]] = []
    peak_mem = 0.0
    ready_ms: Optional[float] = None
    low_cpu_since: Optional[float] = None
    prev_t: Optional[float] = None
    prev_cpu: Optional[float] = None

    while True:
        now = time.monotonic()
        elapsed_s = now - t_launch
        pids = _app_pids(app_path)
        mem_mb, cpu_s = _sample_mac_stats(pids)
        if mem_mb > peak_mem:
            peak_mem = mem_mb
        samples.append((elapsed_s, mem_mb, cpu_s))

        if prev_t is not None and prev_cpu is not None and elapsed_s >= (start_ms / 1000.0):
            dt = max(now - prev_t, 0.001)
            cpu_pct = 100.0 * (cpu_s - prev_cpu) / dt
            if cpu_pct < 10.0:
                if low_cpu_since is None:
                    low_cpu_since = now
                elif ready_ms is None and (now - low_cpu_since) >= 2.0:
                    ready_ms = round((low_cpu_since - t_launch) * 1000.0, 1)
            else:
                low_cpu_since = None

        prev_t = now
        prev_cpu = cpu_s
        if elapsed_s >= duration_s:
            break
        time.sleep(0.5)

    # Idle CPU across 15 s .. end
    s15 = min(samples, key=lambda x: abs(x[0] - 15.0))
    s_end = samples[-1]
    dt_idle = max(s_end[0] - s15[0], 0.001)
    idle_cpu_pct = round(max(0.0, 100.0 * (s_end[2] - s15[2]) / dt_idle), 2)
    mem_30s = round(s_end[1], 2)
    proc_count = len(_app_pids(app_path))
    _close_mac_app(app_path)

    return {
        "run": run_index,
        "load1": load1,
        "start_to_window_ms": round(start_ms, 1),
        "start_to_ready_ms": ready_ms,
        "memory_30s_mb": mem_30s,
        "memory_peak_mb": round(peak_mem, 2),
        "idle_cpu_pct": idle_cpu_pct,
        "procs": proc_count,
    }


def summarize_runs(runs: Sequence[Dict[str, object]], skip_warmup: int = 0) -> Dict[str, object]:
    used = list(runs[skip_warmup:]) if skip_warmup < len(runs) else list(runs)
    def med(key: str) -> Optional[float]:
        vals = [float(r[key]) for r in used if r.get(key) is not None]
        return round(float(statistics.median(vals)), 2) if vals else None
    def rng(key: str) -> Optional[List[float]]:
        vals = [float(r[key]) for r in used if r.get(key) is not None]
        return [round(min(vals), 2), round(max(vals), 2)] if vals else None

    keys = ["start_to_window_ms", "start_to_ready_ms", "memory_30s_mb", "memory_peak_mb", "idle_cpu_pct", "procs"]
    return {
        "count": len(used),
        "medians": {k: med(k) for k in keys},
        "ranges": {k: rng(k) for k in keys},
    }


def check_budgets(results: Dict[str, object], budgets: Dict[str, object]) -> List[str]:
    """Return list of breached stop limits (empty list means PASS)."""
    problems: List[str] = []
    medians = results.get("summary", {}).get("medians", {})
    for metric, rule in budgets.get("limits", {}).items():
        if metric in ("download_bytes", "installed_bytes"):
            val = results.get(metric)
        else:
            val = medians.get(metric)
        if val is None:
            continue
        stop_max = rule.get("stop_max")
        if stop_max is not None and float(val) > float(stop_max):
            problems.append(f"{metric}: measured {val} > stop_max {stop_max}")
    return problems


def cmd_measure_mac(args: argparse.Namespace) -> int:
    quiet = wait_until_quiet(max_load=args.max_load, wait_seconds=args.wait_seconds)
    app_path = str(Path(args.app).resolve())
    tmp_dir = Path(tempfile.mkdtemp(prefix="ks-bench-"))
    try:
        win_wait = compile_mac_win_wait(tmp_dir / "mac_win_wait")
        data_dir = Path(args.data_dir) if args.data_dir else tmp_dir / "data"
        data_dir.mkdir(parents=True, exist_ok=True)
        runs: List[Dict[str, object]] = []
        for i in range(args.runs):
            # Re-verify no build started mid-series.
            busy = find_busy_build_processes(current_ps_lines())
            if busy:
                raise RuntimeError(f"build started during measurement run {i}: {busy[:3]}")
            row = measure_mac_once(app_path, win_wait, data_dir, i, duration_s=args.duration)
            runs.append(row)
            print(json.dumps(row), flush=True)

        dl_bytes = Path(args.dmg).stat().st_size if args.dmg and Path(args.dmg).is_file() else None
        inst_bytes = _dir_size_bytes(Path(app_path))
        payload = {
            "platform": "macos-arm64",
            "version": args.version,
            "app": app_path,
            "quiet_check": quiet,
            "download_bytes": dl_bytes,
            "installed_bytes": inst_bytes,
            "runs": runs,
            "summary": summarize_runs(runs, skip_warmup=0),
        }
        if args.out:
            Path(args.out).parent.mkdir(parents=True, exist_ok=True)
            Path(args.out).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(payload["summary"], indent=2))
        return 0
    finally:
        _close_mac_app(app_path)
        shutil.rmtree(tmp_dir, ignore_errors=True)


def cmd_compare_mac(args: argparse.Namespace) -> int:
    """Compare old vs new DEV .app in randomized order across N rounds (default 8)."""
    wait_until_quiet(max_load=args.max_load, wait_seconds=args.wait_seconds)
    old_app = str(Path(args.old_app).resolve())
    new_app = str(Path(args.new_app).resolve())
    tmp_dir = Path(tempfile.mkdtemp(prefix="ks-bench-cmp-"))
    try:
        win_wait = compile_mac_win_wait(tmp_dir / "mac_win_wait")
        rng = random.Random(args.seed)
        old_rows: List[Dict[str, object]] = []
        new_rows: List[Dict[str, object]] = []
        for r in range(args.rounds):
            order = [("old", old_app), ("new", new_app)]
            rng.shuffle(order)
            for label, app in order:
                data_dir = tmp_dir / f"data-{label}"
                data_dir.mkdir(parents=True, exist_ok=True)
                row = measure_mac_once(app, win_wait, data_dir, r, duration_s=args.duration)
                row["side"] = label
                print(json.dumps(row), flush=True)
                if label == "old":
                    old_rows.append(row)
                else:
                    new_rows.append(row)
        metric = args.metric
        cmp_res = compare_rounds(
            [float(x[metric]) for x in old_rows],
            [float(x[metric]) for x in new_rows],
            min_gain_pct=args.min_gain_pct,
        )
        out = {"metric": metric, "rounds": args.rounds, "comparison": cmp_res, "old": old_rows, "new": new_rows}
        if args.out:
            Path(args.out).parent.mkdir(parents=True, exist_ok=True)
            Path(args.out).write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(cmp_res, indent=2))
        return 0 if cmp_res["all_rounds_pass"] else 1
    finally:
        _close_mac_app(old_app)
        _close_mac_app(new_app)
        shutil.rmtree(tmp_dir, ignore_errors=True)


def cmd_check(args: argparse.Namespace) -> int:
    results = json.loads(Path(args.results).read_text(encoding="utf-8"))
    budgets = json.loads(Path(args.budgets).read_text(encoding="utf-8"))
    problems = check_budgets(results, budgets)
    if problems:
        for p in problems:
            print(f"FAIL  {p}", file=sys.stderr)
        return 1
    print("PASS  all measured metrics within budgets.json limits")
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Karya Code benchmark runner and budget checker")
    sub = p.add_subparsers(dest="cmd", required=True)

    mm = sub.add_parser("measure-mac")
    mm.add_argument("--app", required=True)
    mm.add_argument("--dmg", default="")
    mm.add_argument("--version", default="unknown")
    mm.add_argument("--data-dir", default="")
    mm.add_argument("--runs", type=int, default=10)
    mm.add_argument("--duration", type=float, default=30.0)
    mm.add_argument("--max-load", type=float, default=3.0)
    mm.add_argument("--wait-seconds", type=int, default=60)
    mm.add_argument("--out", default="")
    mm.set_defaults(func=cmd_measure_mac)

    cm = sub.add_parser("compare-mac")
    cm.add_argument("--old-app", required=True)
    cm.add_argument("--new-app", required=True)
    cm.add_argument("--rounds", type=int, default=8)
    cm.add_argument("--metric", default="idle_cpu_pct")
    cm.add_argument("--min-gain-pct", type=float, default=15.0)
    cm.add_argument("--duration", type=float, default=30.0)
    cm.add_argument("--max-load", type=float, default=3.0)
    cm.add_argument("--wait-seconds", type=int, default=60)
    cm.add_argument("--seed", type=int, default=160)
    cm.add_argument("--out", default="")
    cm.set_defaults(func=cmd_compare_mac)

    ck = sub.add_parser("check")
    ck.add_argument("--results", required=True)
    ck.add_argument("--budgets", required=True)
    ck.set_defaults(func=cmd_check)
    return p


if __name__ == "__main__":
    _args = build_parser().parse_args()
    raise SystemExit(_args.func(_args))
