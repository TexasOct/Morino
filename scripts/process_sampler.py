#!/usr/bin/env python3
"""Content-free, read-only macOS counters for explicitly selected PIDs."""
import argparse
import ctypes
from dataclasses import dataclass
import errno
import json
import math
import sys
import time

SCHEMA = "morino-process-sampler-v1"
MAX_PROCESS_SAMPLES = 100000


class RusageInfoV0(ctypes.Structure):
    # SDK sys/resource.h: RUSAGE_INFO_V0, 16-byte UUID + ten uint64_t.
    _fields_ = [("ri_uuid", ctypes.c_uint8 * 16)] + [
        (name, ctypes.c_uint64) for name in (
            "ri_user_time", "ri_system_time", "ri_pkg_idle_wkups", "ri_interrupt_wkups",
            "ri_pageins", "ri_wired_size", "ri_resident_size", "ri_phys_footprint",
            "ri_proc_start_abstime", "ri_proc_exit_abstime")]


class MachTimebaseInfo(ctypes.Structure):
    # SDK mach/mach_time.h: mach_timebase_info_data_t.
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


@dataclass(frozen=True)
class Timebase:
    numer: int
    denom: int

    def __post_init__(self):
        if self.numer <= 0 or self.denom <= 0:
            raise ValueError("timebase must be positive")

    def ticks_to_ns(self, ticks):
        # Convert deltas directly, rather than subtracting rounded totals.
        return ticks * self.numer // self.denom


@dataclass(frozen=True)
class Counters:
    start_ticks: int
    exit_ticks: int
    user_ticks: int
    system_ticks: int
    footprint_bytes: int
    resident_bytes: int


class MacOSReader:
    def __init__(self):
        if sys.platform != "darwin":
            raise RuntimeError("native sampling requires macOS")
        self.libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        self.rusage = self.libproc.proc_pid_rusage
        # libproc.h declares rusage_info_t * (rusage_info_t is void *).
        # The API writes the struct directly into this caller-owned buffer.
        self.rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.POINTER(ctypes.c_void_p)]
        self.rusage.restype = ctypes.c_int
        self.libsystem = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
        function = self.libsystem.mach_timebase_info
        function.argtypes = [ctypes.POINTER(MachTimebaseInfo)]
        function.restype = ctypes.c_int
        info = MachTimebaseInfo()
        if function(ctypes.byref(info)) != 0 or not info.numer or not info.denom:
            raise RuntimeError("mach_timebase_info failed")
        self.timebase = Timebase(info.numer, info.denom)

    def read(self, pid):
        usage = RusageInfoV0()
        ctypes.set_errno(0)
        buffer = ctypes.cast(ctypes.byref(usage), ctypes.POINTER(ctypes.c_void_p))
        if self.rusage(pid, 0, buffer) != 0:
            # Never include exception text, paths, names or process content.
            raise OSError(ctypes.get_errno(), "proc_pid_rusage failed")
        return Counters(usage.ri_proc_start_abstime, usage.ri_proc_exit_abstime,
                        usage.ri_user_time, usage.ri_system_time,
                        usage.ri_phys_footprint, usage.ri_resident_size)


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", type=int, action="append", required=True,
                        help="explicit PID; repeat for multiple processes (no discovery)")
    parser.add_argument("--duration", type=float, default=10.0, help="seconds, 0.01..86400")
    parser.add_argument("--interval", type=float, default=1.0, help="seconds, at least 0.01")
    args = parser.parse_args(argv)
    if any(pid < 1 or pid > 2147483647 for pid in args.pid):
        parser.error("--pid must be 1..2147483647")
    if len(args.pid) != len(set(args.pid)) or len(args.pid) > 64:
        parser.error("provide at most 64 distinct PIDs")
    if not math.isfinite(args.duration) or not 0.01 <= args.duration <= 86400:
        parser.error("--duration must be finite and 0.01..86400 seconds")
    if not math.isfinite(args.interval) or not 0.01 <= args.interval <= args.duration:
        parser.error("--interval must be finite and 0.01..duration seconds")
    if (math.ceil(args.duration / args.interval) + 1) * len(args.pid) > MAX_PROCESS_SAMPLES:
        parser.error("requested schedule exceeds 100000 process samples")
    return args


class ProcessTracker:
    def __init__(self, pid):
        self.pid = pid
        self.identity = None
        self.previous = None
        self.terminal = None

    def sample(self, reader, clock, origin, timebase):
        result = {"pid": self.pid}
        if self.terminal:
            return dict(result, status=self.terminal)
        before = clock()
        try:
            counters = reader.read(self.pid)
        except OSError as error:
            code = error.errno or 0
            status = ("gone" if code in (errno.ESRCH, errno.ENOENT) else
                      "permission_denied" if code in (errno.EPERM, errno.EACCES) else "read_error")
            if status == "gone":
                self.terminal = status
            return dict(result, status=status, errno=code, observed_offset_ns=clock() - origin)
        after = clock()
        observed = (before + after) // 2
        result.update(observed_offset_ns=observed - origin, read_duration_ns=after - before)
        if not counters.start_ticks:
            self.terminal = "invalid_identity"
        elif self.identity is not None and self.identity != counters.start_ticks:
            self.terminal = "pid_reused"
        elif counters.exit_ticks:
            self.terminal = "exited"
        if self.terminal:
            return dict(result, status=self.terminal)
        self.identity = counters.start_ticks
        result.update(status="ok", proc_start_abstime_ticks=self.identity,
                      physical_footprint_bytes=counters.footprint_bytes,
                      resident_bytes=counters.resident_bytes,
                      cpu_user_ticks=counters.user_ticks, cpu_system_ticks=counters.system_ticks,
                      cpu_user_ns=timebase.ticks_to_ns(counters.user_ticks),
                      cpu_system_ns=timebase.ticks_to_ns(counters.system_ticks),
                      cpu_interval=None, cpu_status="baseline")
        if self.previous:
            previous_time, previous = self.previous
            elapsed = observed - previous_time
            user = counters.user_ticks - previous.user_ticks
            system = counters.system_ticks - previous.system_ticks
            if elapsed <= 0:
                result["cpu_status"] = "nonpositive_interval"
            elif user < 0 or system < 0:
                result["cpu_status"] = "counter_regressed"
            else:
                user_ns, system_ns = timebase.ticks_to_ns(user), timebase.ticks_to_ns(system)
                result["cpu_status"] = "ok"
                result["cpu_interval"] = {
                    "elapsed_ns": elapsed, "user_ticks": user, "system_ticks": system,
                    "user_ns": user_ns, "system_ns": system_ns,
                    "percent_one_core": (user_ns + system_ns) * 100 / elapsed}
        self.previous = observed, counters
        return result


def memory_summary(values):
    if not values:
        return None
    return {"first_bytes": values[0], "last_bytes": values[-1],
            "min_bytes": min(values), "max_bytes": max(values),
            "mean_bytes": sum(values) / len(values), "last_minus_first_bytes": values[-1] - values[0]}


def summarize(frames, pids):
    processes = []
    for pid in pids:
        samples = [sample for frame in frames for sample in frame["processes"] if sample["pid"] == pid]
        good = [sample for sample in samples if sample["status"] == "ok"]
        intervals = [sample["cpu_interval"] for sample in good if sample["cpu_interval"] is not None]
        elapsed = sum(item["elapsed_ns"] for item in intervals)
        user_ns = sum(item["user_ns"] for item in intervals)
        system_ns = sum(item["system_ns"] for item in intervals)
        counts = {}
        for sample in samples:
            counts[sample["status"]] = counts.get(sample["status"], 0) + 1
        processes.append({
            "pid": pid, "status_counts": counts, "available_samples": len(good),
            "proc_start_abstime_ticks": good[0]["proc_start_abstime_ticks"] if good else None,
            "physical_footprint": memory_summary([s["physical_footprint_bytes"] for s in good]),
            "resident": memory_summary([s["resident_bytes"] for s in good]),
            "cpu": {"valid_intervals": len(intervals), "covered_elapsed_ns": elapsed,
                    "user_ns": user_ns, "system_ns": system_ns,
                    "mean_percent_one_core": (user_ns + system_ns) * 100 / elapsed if elapsed else None}})
    complete = [frame["aggregate"]["physical_footprint_sum_bytes_non_deduplicated"]
                for frame in frames if frame["aggregate"]["complete"]]
    return {"processes": processes,
            "aggregate": {"non_deduplicated": True, "complete_frames": len(complete),
                          "physical_footprint_sum": memory_summary(complete)}}


def collect(pids, duration, interval, reader, clock=time.monotonic_ns, sleep=time.sleep):
    origin = clock()
    duration_ns, interval_ns = round(duration * 1e9), round(interval * 1e9)
    trackers = [ProcessTracker(pid) for pid in pids]
    frames = []
    status = "completed"
    try:
        while True:
            frame_start = clock() - origin
            samples = [tracker.sample(reader, clock, origin, reader.timebase) for tracker in trackers]
            good = [sample for sample in samples if sample["status"] == "ok"]
            frames.append({"started_offset_ns": frame_start, "processes": samples,
                           "aggregate": {
                               "non_deduplicated": True, "available_processes": len(good),
                               "complete": len(good) == len(pids),
                               "physical_footprint_sum_bytes_non_deduplicated":
                                   sum(s["physical_footprint_bytes"] for s in good) if good else None}})
            now = clock() - origin
            if frame_start >= duration_ns or all(tracker.terminal for tracker in trackers):
                break
            # A slow frame may straddle the deadline. Still start a final frame
            # at/after it, rather than treating that earlier read as an endpoint.
            if now < duration_ns:
                # Skip missed slots: no burst of catch-up reads.
                target = min(((now // interval_ns) + 1) * interval_ns, duration_ns)
                sleep(max(0, (origin + target - clock()) / 1e9))
    except KeyboardInterrupt:
        status = "interrupted"
    return {
        "schema": SCHEMA, "status": status,
        "configuration": {"pids": pids, "duration_seconds": duration, "interval_seconds": interval},
        "timebase": {"numer": reader.timebase.numer, "denom": reader.timebase.denom,
                     "raw_cpu_unit": "mach_absolute_time_ticks", "converted_cpu_unit": "nanoseconds"},
        "clock": "monotonic_ns; per-read midpoint; actual deltas, not requested intervals",
        "elapsed_ns": clock() - origin,
        "limits": ["physical footprint is not RSS", "aggregate footprints are non-deduplicated",
                   "per-PID reads are sequential, not atomic", "CPU percent uses one core; may exceed 100",
                   "short samples do not establish a leak", "PID identity is pinned at first successful read"],
        "samples": frames, "summary": summarize(frames, pids)}


def main(argv=None):
    args = arguments(argv)
    try:
        reader = MacOSReader()
    except KeyboardInterrupt:
        json.dump({"schema": SCHEMA, "status": "interrupted", "samples": [], "summary": None}, sys.stdout)
        sys.stdout.write("\n")
        return 130
    except (OSError, AttributeError, RuntimeError, ValueError):
        json.dump({"schema": SCHEMA, "status": "unavailable", "reason": "macOS_counter_setup_failed"}, sys.stdout)
        sys.stdout.write("\n")
        return 1
    report = collect(args.pid, args.duration, args.interval, reader)
    json.dump(report, sys.stdout, indent=2, sort_keys=True, allow_nan=False)
    sys.stdout.write("\n")
    if report["status"] == "interrupted":
        return 130
    return 0 if any(process["available_samples"] for process in report["summary"]["processes"]) else 1


if __name__ == "__main__":
    sys.exit(main())
