#!/usr/bin/env python3
"""Exercise the actual daemon executable, not a Cargo test-profile binary."""

import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def main(binary):
    with tempfile.TemporaryDirectory(prefix="morino-smoke-", dir="/tmp") as tmp:
        root = Path(tmp)
        socket = root / "run/daemon.sock"
        env = os.environ | {
            "MORINO_HOME": str(root / "home"),
            "MORINO_UI_DATA_DIR": str(root / "data"),
            "MORINO_SESSION_DIR": str(root / "data/sessions"),
            "MORINO_LOG_DIR": str(root / "logs"),
            "MORINO_LISTEN_REMOTE": "invalid-if-read",
        }
        with subprocess.Popen([binary, "--unix-only", "--listen", socket], env=env) as daemon:
            try:
                deadline = time.monotonic() + 20
                while True:
                    probe = subprocess.run([binary, "health", "--socket", socket],
                                           capture_output=True, text=True, timeout=4)
                    if probe.returncode == 0:
                        break
                    if daemon.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(f"standalone daemon not ready: {probe.stderr.strip()}")
                    time.sleep(0.2)
                daemon.terminate()
                if daemon.wait(timeout=30) != 0 or socket.exists():
                    raise RuntimeError("daemon did not remove its socket and exit cleanly")
            finally:
                if daemon.poll() is None:
                    daemon.kill()


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
