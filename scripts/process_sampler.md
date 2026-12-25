# Content-free macOS process sampler

`process_sampler.py` is a Python 3 stdlib-only, read-only command for explicit
PIDs. It does not discover processes or control their lifecycle. Obtain PIDs
separately and opt in to each one; the sampler never reads command lines,
process names, environments, windows, files, messages or transcripts. It needs
neither root nor task ports and does not attach a debugger or signal a process.

```sh
python3 scripts/process_sampler.py --pid 12345 --pid 12346 \
  --duration 30 --interval 1 > /tmp/morino-process-counters.json
```

Replace the example PIDs with the intended running processes. Do not restart
an app just to sample it. Use a new output filename for each comparable run.
JSON goes to stdout; argument errors go to stderr. Exit codes are 0 if at least
one process sample succeeded, 1 if setup failed or none succeeded, 2 for invalid
arguments, and 130 for Ctrl-C. A 0 exit code does **not** imply complete coverage;
inspect per-process `status_counts`, samples, and aggregate `complete_frames`.
Ctrl-C during collection emits completed frames and their summary; an in-flight
partial multi-PID frame is discarded. Ctrl-C during native setup emits an empty
interrupted result. No process-control cleanup is needed.

## Timing and units

- Required repeated `--pid`: 1..2147483647, at most 64 distinct PIDs; no default,
  self-selection, name lookup, child expansion or process listing.
- `--duration`: finite 0.01..86400 seconds (default 10).
- `--interval`: finite 0.01..duration seconds (default 1). A requested schedule
  may contain at most 100000 individual process samples including endpoints.
- Collection starts with a baseline, skips missed slots instead of issuing
  catch-up bursts, and includes a final endpoint at/after the requested duration.
  Reads and scheduling can extend actual elapsed time. All-terminal PIDs end
  collection early. Permission/read failures can recover and are retried.
- `ri_user_time` and `ri_system_time` are raw Mach absolute-time **ticks**, not
  nanoseconds. `mach_timebase_info` supplies the runtime `numer` and `denom`;
  conversion is integer `ticks * numer // denom`. For example, 24000000 ticks
  at 125/3 is 1000000000 ns. Raw totals, converted totals, and raw/converted
  interval deltas are retained. Delta conversion precedes rounding.
- Intervals use actual `time.monotonic_ns()` per-read midpoints, not wall time
  or the requested interval. JSON includes read durations and offsets. CPU
  percent is `(user_delta_ns + system_delta_ns) / elapsed_ns * 100`: 100 means
  one full core, so a multithreaded process can exceed 100. First samples have
  no CPU interval; regression/nonpositive intervals are flagged and excluded
  from CPU summaries. CPU summaries weight valid intervals by elapsed time.

## Identity, memory, privacy and limits

The backend uses `proc_pid_rusage(pid, RUSAGE_INFO_V0, ...)`, with the 96-byte
version-0 struct from the installed macOS SDK's `sys/resource.h` and signature
from `libproc.h`; `mach/mach_time.h` defines the two-uint32 timebase struct.
It reads only CPU counters, physical footprint, resident bytes, and process
start/exit absolute-time counters. The unused UUID is not emitted. Native
libraries load only when explicitly running the command on macOS.

The first successful read pins `ri_proc_start_abstime` for each PID. A changed
start value, reported exit, missing identity, or gone PID is terminal; no later
read follows a replacement process. A PID can already have been reused before
the first successful read: this utility cannot establish pre-baseline identity.
Permission failures and other read errors retain only a fixed status and errno,
never OS exception text. Counters after a permission gap are differenced against
the preceding successful observation only if the identity still matches.

Physical footprint is **not RSS**. JSON reports both
`physical_footprint_bytes` and `resident_bytes` separately. Aggregate footprints
are explicitly **non-deduplicated** sums across sequential, non-atomic reads;
they are not unique system memory consumption. A partial frame sums only
available PIDs and marks `complete: false` (no available values gives null, not
zero). Aggregate memory summaries include only complete frames, avoiding
misleading changes caused by missing PIDs. Memory summaries contain first,
last, min, max, arithmetic sample mean and last-minus-first bytes, not a slope
or leak classification. Short samples do not establish a leak.

Use the same explicit PID set, duration/interval, app state and workload for
comparisons; JSON records the configuration but deliberately omits app content,
version, full command lines, environment and machine identifiers. Keep any
build provenance outside this content-free counter artifact. This is neither
a UI benchmark nor a privileged profiler; permission restrictions may prevent
some measurements. Bounded schedules are buffered in memory until completion
or interruption, not streamed or crash-durable.

## Portable focused tests

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts \
  -p test_process_sampler.py -v
```

Tests use fake readers, native-library functions and monotonic clocks; no macOS
libraries, third-party packages, live PIDs, UI or process-control APIs are needed.
They cover ABI offsets, 125/3 tick conversion, actual deltas, PID reuse/exit,
permission errors, Ctrl-C, CLI validation, privacy-shaped JSON and summaries.
Existing diagnostic scripts are unchanged; this command does not correct or
reinterpret their historical artifacts.
