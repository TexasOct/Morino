#!/usr/bin/env python3
"""Build the standalone archive and stage the same native binary for the image."""

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import tarfile
from pathlib import Path

from distribute import ROOT, VERSION, collect_notices, js, run
import prebuilt

TEMPLATES = Path(__file__).resolve().parent / "daemon"
TARGETS = {
    ("Linux", "x86_64"): ("linux-amd64", "x86_64-unknown-linux-gnu", "ELF 64-bit", "x86-64"),
    ("Linux", "aarch64"): ("linux-arm64", "aarch64-unknown-linux-gnu", "ELF 64-bit", "ARM aarch64"),
    ("Darwin", "arm64"): ("macos-arm64", "aarch64-apple-darwin", "Mach-O 64-bit", "arm64"),
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _resolve_native(expected):
    native = TARGETS.get((platform.system(), platform.machine()))
    if native is None or native[0] != expected:
        raise SystemExit(f"not running natively on {expected}: {platform.system()} {platform.machine()}")
    return native


def _compile_daemon_binaries(target, kind, cpu, *, env=None):
    messages = subprocess.check_output(
        ["cargo", "build", "--locked", "--profile", "dist",
         "-p", "morino-daemon", "--bin", "morino-daemon",
         "-p", "morino-supervisor", "--bin", "morino-supervisor",
         "--message-format=json-render-diagnostics"],
        cwd=ROOT,
        text=True,
        env=env,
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
    _verify_executables(target, kind, cpu, binary, supervisor)
    return binary, supervisor


def _verify_executables(target, kind, cpu, binary, supervisor):
    for label, path in (("daemon", binary), ("supervisor", supervisor)):
        description = run("file", "-b", path)
        if kind not in description or cpu not in description:
            raise SystemExit(f"unexpected {label} binary for {target}: {description}")
        subprocess.run([path, "--help"], check=True)


def build_prebuilt(output, expected):
    target, triple, kind, cpu = _resolve_native(expected)
    prebuilt_target = prebuilt.DAEMON_TO_PREBUILT_TARGET[target]
    output = output.resolve()
    if output.exists():
        raise SystemExit(f"prebuilt output already exists: {output}")
    clean_env = prebuilt.clean_build_env()
    binary, supervisor = _compile_daemon_binaries(target, kind, cpu, env=clean_env)
    output.mkdir(parents=True, exist_ok=False)
    bin_dir = output / "bin"
    bin_dir.mkdir()
    components = {}
    for comp_name, src, dest_name in (
        ("daemon", binary, "morino-daemon"),
        ("supervisor", supervisor, "morino-supervisor"),
    ):
        dst = bin_dir / dest_name
        shutil.copy2(src, dst)
        dst.chmod(0o755)
        components[comp_name] = {
            "kind": "file",
            "path": dst.relative_to(output).as_posix(),
            "sha256": prebuilt.sha256_file(dst),
        }
    collect_notices(output, target=triple)
    components["licenses"] = {
        "kind": "tree",
        "path": "licenses",
        "sha256": prebuilt.tree_digest(output / "licenses"),
    }
    return prebuilt.write_manifest(
        output,
        target=prebuilt_target,
        triple=triple,
        version=VERSION,
        source_commit=run("git", "rev-parse", "HEAD", cwd=ROOT),
        source_dirty=bool(run("git", "status", "--porcelain", cwd=ROOT)),
        cargo_lock_sha256=prebuilt.sha256_file(ROOT / "Cargo.lock"),
        rustc=run("rustc", "--version", cwd=ROOT),
        components=components,
    )


def _parse_public_keys(raw):
    keys = []
    seen = set()
    for part in raw.split(","):
        key = part.strip()
        if key and key not in seen:
            seen.add(key)
            keys.append(key)
    return keys


def _resolve_updater_version():
    return os.environ.get("MORINO_OTA_NIGHTLY_IDENTITY", "").strip() or VERSION


def build(output, expected, *, prebuilt_dir=None):
    target, triple, kind, cpu = _resolve_native(expected)
    output.mkdir(parents=True, exist_ok=False)
    updater_version = _resolve_updater_version()
    public_keys = _parse_public_keys(os.environ.get("MORINO_OTA_PUBLIC_KEYS", ""))
    if prebuilt_dir is not None:
        manifest = prebuilt.load_and_verify_manifest(
            Path(prebuilt_dir),
            expected_target=prebuilt.DAEMON_TO_PREBUILT_TARGET[target],
            required_components=("daemon", "supervisor", "licenses"),
        )
        resolved = manifest["resolved"]
        binary = resolved["daemon"]
        supervisor = resolved["supervisor"]
        _verify_executables(target, kind, cpu, binary, supervisor)
        licenses_src = resolved["licenses"]
        build_meta = {
            "version": updater_version,
            "target": triple,
            "commit": manifest["source_commit"],
            "lock_sha256": manifest["cargo_lock_sha256"],
            "rustc": manifest["rustc"],
            "assembled_from_prebuilt": True,
            "prebuilt_manifest_sha256": manifest["manifest_sha256"],
        }
    else:
        binary, supervisor = _compile_daemon_binaries(target, kind, cpu)
        licenses_src = None
        build_meta = {
            "version": updater_version,
            "target": triple,
            "commit": run("git", "rev-parse", "HEAD", cwd=ROOT),
            "lock_sha256": digest(ROOT / "Cargo.lock"),
            "rustc": run("rustc", "--version", cwd=ROOT),
        }
    if public_keys:
        build_meta["public_keys"] = public_keys

    linux = target.startswith("linux-")
    name = f"morino-daemon-{VERSION}-{target}"
    stage = output / name
    (stage / "bin").mkdir(parents=True)
    (stage / "config").mkdir()
    shutil.copy2(binary, stage / "bin" / "morino-daemon")
    shutil.copy2(supervisor, stage / "bin" / "morino-supervisor")
    binary = stage / "bin" / "morino-daemon"
    supervisor = stage / "bin" / "morino-supervisor"
    binary.chmod(0o755)
    supervisor.chmod(0o755)
    config = ["morino-daemon.service", "daemon.env.example"] if linux else ["app.morino.daemon.plist"]
    for filename in config:
        shutil.copy2(TEMPLATES / filename, stage / "config" / filename)
    shutil.copy2(TEMPLATES / "README.md", stage / "README.md")
    if licenses_src is not None:
        shutil.copytree(licenses_src, stage / "licenses")
    else:
        collect_notices(stage, target=triple)
    build_meta["binary_sha256"] = digest(binary)
    build_meta["supervisor_sha256"] = digest(supervisor)
    js(stage / "build.json", build_meta)
    dist = output / "host"
    dist.mkdir()
    with tarfile.open(dist / f"{name}.tar.gz", "w:gz") as archive:
        archive.add(stage, arcname=name)
    if linux:
        context = output / "image"
        context.mkdir()
        shutil.copy2(TEMPLATES / "Dockerfile", context / "Dockerfile")
        shutil.copy2(binary, context / binary.name)
        shutil.copy2(stage / "build.json", context / "morino-daemon.build.json")
        shutil.copytree(stage / "licenses", context / "licenses")
        (output / "image-tag").write_text(f"morino-daemon:{VERSION}-{target}\n")
        (output / "binary-sha256").write_text(f"{digest(binary)}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=[value[0] for value in TARGETS.values()])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--build-prebuilt", type=Path, metavar="DIR")
    mode.add_argument("--prebuilt-dir", type=Path, metavar="DIR")
    parser.add_argument("--output-dir", type=Path)
    args = parser.parse_args()
    if args.build_prebuilt:
        if args.output_dir is not None:
            parser.error("--output-dir cannot be used with --build-prebuilt")
        print(build_prebuilt(args.build_prebuilt, args.target))
        return
    if args.output_dir is None:
        parser.error("--output-dir is required unless --build-prebuilt is set")
    build(args.output_dir.resolve(), args.target, prebuilt_dir=args.prebuilt_dir)


if __name__ == "__main__":
    main()
