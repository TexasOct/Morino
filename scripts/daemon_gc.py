#!/usr/bin/env python3
"""Reap daemons and supervisors orphaned by tests.

A test daemon listens on a socket inside the test's temporary directory.
When the test passes it calls `LocalDaemon::shutdown`; when it panics, times
out or is killed, the directory disappears, the process is reparented to init
and the daemon keeps running with nothing left to talk to. `LocalDaemon`'s
`Drop` intentionally does not kill, because a client handle never owns daemon
lifetime.

That makes "socket gone" the signal of an orphan: a daemon a person or the
installed app runs still owns its socket, and a daemon a live test just
started still has a live parent. Both are left alone.

Usage:
    python3 scripts/daemon_gc.py           # reap orphans
    python3 scripts/daemon_gc.py --check   # report only, exit 1 when any remain
"""

import os
import signal
import subprocess
import sys
import time

# Product executable -> argument that names the socket it publishes.
PRODUCTS = {
    "octarium-daemon": "--listen",
    "octarium-supervisor": "--socket",
}
GRACE_SECONDS = 3.0


def processes():
    """Yield (pid, ppid, argv) for every process, newest state on each call."""
    output = subprocess.run(
        ["ps", "-ww", "-eo", "pid=,ppid=,command="],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    for line in output.splitlines():
        fields = line.split(None, 2)
        if len(fields) < 3:
            continue
        pid, ppid, command = fields
        yield int(pid), int(ppid), command.split()


def socket_argument(argv, flag):
    if flag in argv:
        index = argv.index(flag)
        if index + 1 < len(argv):
            return argv[index + 1]
    return None


def orphans(reader=processes, exists=os.path.exists):
    """Find products whose socket is gone and whose owner is gone with it."""
    live = {pid: (ppid, argv) for pid, ppid, argv in reader()}
    candidates = {}
    for pid, (ppid, argv) in live.items():
        flag = PRODUCTS.get(os.path.basename(argv[0]))
        if flag is None:
            continue
        socket = socket_argument(argv, flag)
        if socket is None or exists(socket):
            continue
        candidates[pid] = (ppid, argv, socket)
    # A daemon started by a supervisor is orphaned with it, so drop children
    # of orphans in the same pass.
    reaped = {
        pid
        for pid, (ppid, _, _) in candidates.items()
        if ppid == 1 or ppid not in live
    }
    changed = True
    while changed:
        changed = False
        for pid, (ppid, _, _) in candidates.items():
            if pid not in reaped and ppid in reaped:
                reaped.add(pid)
                changed = True
    return {pid: candidates[pid] for pid in reaped}


def stop(pid):
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return True
    deadline = time.monotonic() + GRACE_SECONDS
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return True
    return False


def main():
    check = "--check" in sys.argv[1:]
    found = orphans()
    if not found:
        return 0
    for pid, (_, argv, socket) in sorted(found.items()):
        name = os.path.basename(argv[0])
        if check:
            print(f"orphaned {name} pid {pid} (socket {socket} is gone)", file=sys.stderr)
        else:
            status = "reaped" if stop(pid) else "still running"
            print(f"{status} {name} pid {pid} (socket {socket} is gone)", file=sys.stderr)
    return 1 if check else 0


def reap():
    """Reap every orphan and report it; returns the number of processes seen."""
    found = orphans()
    for pid, (_, argv, socket) in sorted(found.items()):
        name = os.path.basename(argv[0])
        status = "reaped" if stop(pid) else "still running"
        print(f"{status} {name} pid {pid} (socket {socket} is gone)", file=sys.stderr)
    if found:
        print(f"daemon-gc: {len(found)} leftover daemon process(es) reclaimed", file=sys.stderr)
    return len(found)


if __name__ == "__main__":
    sys.exit(main())
