#!/usr/bin/env python3
"""Build real app artifacts, then run their shared public-seam integration suite.

Arguments are forwarded to nextest, e.g. --features ui-tests --test client_ui.
A leading -- instead executes the remaining command with the artifact environment.
Uses Cargo's emitted executable paths, including custom target directories.
Daemons spawned by tests that panic or time out outlive the test process; the
sweep in scripts/daemon_gc.py reaps them before and after the run.
"""
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import daemon_gc


def main():
    command = [
        "cargo", "build", "-p", "octarium-daemon", "-p", "octarium-supervisor",
        "--bins", "--locked", "--offline", "--message-format=json-render-diagnostics",
    ]
    artifacts = {}
    with subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE, text=True) as build:
        assert build.stdout is not None
        for line in build.stdout:
            message = json.loads(line)
            if message.get("reason") == "compiler-message":
                rendered = message["message"].get("rendered")
                if rendered:
                    print(rendered, file=sys.stderr, end="")
            elif message.get("reason") == "compiler-artifact" and message.get("executable"):
                artifacts[message["target"]["name"]] = str(Path(message["executable"]).resolve())
        status = build.wait()
    if status:
        return status
    environment = os.environ.copy()
    for name, variable in [
        ("octarium-daemon", "OCTARIUM_TEST_DAEMON"),
        ("octarium-supervisor", "OCTARIUM_TEST_SUPERVISOR"),
    ]:
        artifact = artifacts.get(name)
        if not artifact or not Path(artifact).is_file():
            raise RuntimeError(f"Cargo did not produce {name}")
        environment[variable] = artifact
    arguments = sys.argv[1:]
    if arguments[:1] == ["--"]:
        command = arguments[1:]
        if not command:
            raise RuntimeError("expected a command after --")
    else:
        command = [
            "cargo", "nextest", "run", "-p", "octarium-client-daemon-tests",
            "--locked", "--offline", *arguments,
        ]
    daemon_gc.reap()
    status = subprocess.run(command, cwd=ROOT, env=environment, check=False).returncode
    daemon_gc.reap()
    return status


if __name__ == "__main__":
    sys.exit(main())
