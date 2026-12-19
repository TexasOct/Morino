#!/usr/bin/env python3
"""Build the standalone archive and stage the same native binary for the image."""

import argparse
import hashlib
import json
import platform
import shutil
import subprocess
import tarfile
from pathlib import Path

from distribute import ROOT, VERSION, collect_notices, js, run

TEMPLATES = Path(__file__).resolve().parent / "daemon"
TARGETS = {
    ("Linux", "x86_64"): ("linux-amd64", "x86_64-unknown-linux-gnu", "ELF 64-bit", "x86-64"),
    ("Linux", "aarch64"): ("linux-arm64", "aarch64-unknown-linux-gnu", "ELF 64-bit", "ARM aarch64"),
    ("Darwin", "arm64"): ("macos-arm64", "aarch64-apple-darwin", "Mach-O 64-bit", "arm64"),
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def build(output, expected):
    native = TARGETS.get((platform.system(), platform.machine()))
    if native is None or native[0] != expected:
        raise SystemExit(f"not running natively on {expected}: {platform.system()} {platform.machine()}")
    target, triple, kind, cpu = native
    output.mkdir(parents=True, exist_ok=False)
    messages = subprocess.check_output(
        ["cargo", "build", "--locked", "--profile", "dist",
         "-p", "octarium-daemon", "--bin", "morino-daemon",
         "-p", "octarium-supervisor", "--bin", "morino-supervisor",
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, text=True,
    )
    records = [
        record for line in messages.splitlines()
        if (record := json.loads(line)).get("reason") == "compiler-artifact"
        and record.get("executable")
    ]
    binaries = [Path(record["executable"]) for record in records if record["target"]["name"] == "morino-daemon"]
    supervisors = [Path(record["executable"]) for record in records if record["target"]["name"] == "morino-supervisor"]
    if len(binaries) != 1:
        raise SystemExit(f"Cargo did not report exactly one daemon executable: {binaries}")
    if len(supervisors) != 1:
        raise SystemExit(f"Cargo did not report exactly one supervisor executable: {supervisors}")
    binary, = binaries
    supervisor, = supervisors
    for label, path in (("daemon", binary), ("supervisor", supervisor)):
        description = run("file", "-b", path)
        if kind not in description or cpu not in description:
            raise SystemExit(f"unexpected {label} binary for {target}: {description}")
        subprocess.run([path, "--help"], check=True)

    linux = target.startswith("linux-")
    name = f"morino-daemon-{VERSION}-{target}"
    stage = output / name
    (stage / "bin").mkdir(parents=True)
    (stage / "config").mkdir()
    shutil.copy2(binary, stage / "bin" / "morino-daemon")
    shutil.copy2(supervisor, stage / "bin" / "morino-supervisor")
    binary = stage / "bin" / "morino-daemon"
    supervisor = stage / "bin" / "morino-supervisor"
    config = ["morino-daemon.service", "daemon.env.example"] if linux else ["app.morino.daemon.plist"]
    for filename in config:
        shutil.copy2(TEMPLATES / filename, stage / "config" / filename)
    shutil.copy2(TEMPLATES / "README.md", stage / "README.md")
    collect_notices(stage, target=triple)
    js(stage / "build.json", {
        "version": VERSION,
        "target": triple,
        "commit": run("git", "rev-parse", "HEAD", cwd=ROOT),
        "lock_sha256": digest(ROOT / "Cargo.lock"),
        "binary_sha256": digest(binary),
        "supervisor_sha256": digest(supervisor),
        "rustc": run("rustc", "--version", cwd=ROOT),
    })
    dist = output / "host"
    dist.mkdir()
    with tarfile.open(dist / f"{name}.tar.gz", "w:gz") as archive:
        archive.add(stage, arcname=name)
    if linux:
        context = output / "image"
        context.mkdir()
        shutil.copy2(TEMPLATES / "Dockerfile", context / "Dockerfile")
        shutil.copy2(binary, context / binary.name)
        shutil.copytree(stage / "licenses", context / "licenses")
        (output / "image-tag").write_text(f"morino-daemon:{VERSION}-{target}\n")
        (output / "binary-sha256").write_text(f"{digest(binary)}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=[value[0] for value in TARGETS.values()])
    parser.add_argument("--output-dir", required=True, type=Path)
    args = parser.parse_args()
    build(args.output_dir.resolve(), args.target)


if __name__ == "__main__":
    main()
