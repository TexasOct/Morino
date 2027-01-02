#!/usr/bin/env python3
"""Dispatch unsigned release bundles to a remote signer repository and verify returned artifacts."""

from __future__ import annotations

import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile

REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCE_REPO = "TexasOct/Morino"
DEFAULT_EVENT_TYPE = "sign-morino-release"
DEFAULT_PRESIGN_TTL = 3600
MIN_PRESIGN_TTL = 900
MAX_PRESIGN_TTL = 7200
DEFAULT_POLL_INTERVAL = 15
DEFAULT_TIMEOUT_SECONDS = 2700
MAX_DISPATCH_PAYLOAD_KEYS = 10

REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
EVENT_TYPE_RE = re.compile(r"^[A-Za-z0-9._-]{1,100}$")
TEAM_ID_RE = re.compile(r"^[A-Z0-9]{10}$")
BUNDLE_ID_RE = re.compile(r"^[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
NIGHTLY_TAG_RE = re.compile(r"^nightly-([0-9]{12})-[0-9a-f]{12}$")

MACOS_EVIDENCE_FILES = (
    "Morino.app-SHA256SUMS",
    "notary-submit.json",
    "notary-log.json",
    "notary-app-submit.json",
    "notary-app-log.json",
)


def sha256_file(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def parse_checksums(path: Path) -> dict[str, str]:
    result: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        digest, name = stripped.split(maxsplit=1)
        result[name.removeprefix("./")] = digest
    return result


def validate_repo(value: str) -> str:
    repo = value.strip()
    if not REPO_RE.fullmatch(repo):
        raise RuntimeError(f"Invalid GitHub repository identifier: {value!r}")
    return repo


def validate_event_type(value: str) -> str:
    event = value.strip()
    if not EVENT_TYPE_RE.fullmatch(event):
        raise RuntimeError(f"Invalid repository_dispatch event type: {value!r}")
    return event


def validate_team_id(value: str) -> str:
    team = value.strip()
    if not TEAM_ID_RE.fullmatch(team):
        raise RuntimeError("MORINO_EXPECTED_TEAM_ID must be a 10-character Apple Team ID")
    return team


def validate_bundle_id(value: str, label: str = "bundle ID") -> str:
    bundle = value.strip()
    if not BUNDLE_ID_RE.fullmatch(bundle):
        raise RuntimeError(f"Invalid {label}: {value!r}")
    return bundle


def validate_sha256(value: str, label: str = "SHA-256") -> str:
    digest = value.strip().lower()
    if not SHA256_RE.fullmatch(digest):
        raise RuntimeError(f"Invalid {label} digest: {value!r}")
    return digest


def compute_ios_build_number(channel: str, tag: str, run_number: str) -> str:
    if channel == "nightly":
        match = NIGHTLY_TAG_RE.fullmatch(tag.strip())
        if not match:
            raise RuntimeError(f"Cannot derive iOS nightly build number from tag: {tag!r}")
        return match.group(1)
    cleaned = run_number.strip()
    if cleaned.isascii() and cleaned.isdigit() and int(cleaned) > 0:
        return cleaned
    return datetime.now(timezone.utc).strftime("%Y%m%d%H%M")


def build_correlation_id(platform_name: str, run_id: str, run_attempt: str, commit: str) -> str:
    if platform_name not in ("macos", "ios"):
        raise RuntimeError(f"Unsupported remote-sign platform: {platform_name!r}")
    rid = run_id.strip() or "0"
    attempt = run_attempt.strip() or "1"
    short = commit.strip()[:12]
    if not rid.isdecimal() or not attempt.isdecimal() or not re.fullmatch(r"[0-9a-f]{7,12}", short):
        raise RuntimeError("Invalid run metadata for remote-sign correlation_id")
    return f"morino-{platform_name}-{rid}-{attempt}-{short}"


def _aws_env(access_key: str, secret_key: str) -> dict[str, str]:
    env = os.environ.copy()
    env.update(
        {
            "AWS_ACCESS_KEY_ID": access_key,
            "AWS_SECRET_ACCESS_KEY": secret_key,
            "AWS_DEFAULT_REGION": "auto",
            "AWS_PAGER": "",
            "AWS_REQUEST_CHECKSUM_CALCULATION": "when_required",
        }
    )
    return env


def validate_presigned_url(url: str, endpoint: str, bucket: str) -> str:
    parsed_url = urllib.parse.urlsplit(url.strip())
    parsed_ep = urllib.parse.urlsplit(endpoint.strip())
    if parsed_url.scheme != "https" or not parsed_url.hostname:
        raise RuntimeError("Presigned R2 URL must use HTTPS with a valid host")
    ep_host = (parsed_ep.hostname or "").lower()
    url_host = parsed_url.hostname.lower()
    allowed_hosts = {ep_host, f"{bucket.lower()}.{ep_host}"}
    if not ep_host or url_host not in allowed_hosts:
        raise RuntimeError(f"Presigned R2 URL host {url_host!r} does not match configured endpoint")
    return url.strip()


def stage_to_r2(
    archive_path: Path,
    *,
    bucket: str,
    endpoint: str,
    access_key: str,
    secret_key: str,
    correlation_id: str,
    ttl_seconds: int = DEFAULT_PRESIGN_TTL,
    run_cmd=None,
) -> tuple[str, str]:
    if not archive_path.is_file():
        raise RuntimeError(f"Unsigned archive does not exist: {archive_path}")
    ttl = max(MIN_PRESIGN_TTL, min(MAX_PRESIGN_TTL, int(ttl_seconds)))
    key = f"remote-sign/v1/{correlation_id}/{archive_path.name}"
    s3_uri = f"s3://{bucket}/{key}"
    env = _aws_env(access_key, secret_key)
    exec_cmd = run_cmd or (
        lambda cmd, e: subprocess.check_output(cmd, text=True, env=e).strip()
    )
    exec_cmd(
        ["aws", "--endpoint-url", endpoint, "s3", "cp", str(archive_path), s3_uri, "--only-show-errors"],
        env,
    )
    try:
        presigned = exec_cmd(
            ["aws", "--endpoint-url", endpoint, "s3", "presign", s3_uri, "--expires-in", str(ttl)],
            env,
        )
        validated = validate_presigned_url(presigned, endpoint, bucket)
    except BaseException:
        delete_from_r2(
            key,
            bucket=bucket,
            endpoint=endpoint,
            access_key=access_key,
            secret_key=secret_key,
            run_cmd=run_cmd,
        )
        raise
    return key, validated


def delete_from_r2(
    object_key: str,
    *,
    bucket: str,
    endpoint: str,
    access_key: str,
    secret_key: str,
    run_cmd=None,
) -> None:
    s3_uri = f"s3://{bucket}/{object_key}"
    env = _aws_env(access_key, secret_key)
    exec_cmd = run_cmd or (
        lambda cmd, e: subprocess.check_output(cmd, text=True, env=e, stderr=subprocess.STDOUT).strip()
    )
    try:
        exec_cmd(
            ["aws", "--endpoint-url", endpoint, "s3", "rm", s3_uri, "--only-show-errors"],
            env,
        )
    except Exception:
        print(
            f"warning: failed to remove temporary R2 object {object_key}",
            file=sys.stderr,
        )


def _parse_iso_utc(raw: str) -> datetime:
    text = raw.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    dt = datetime.fromisoformat(text)
    return dt.replace(tzinfo=timezone.utc) if dt.tzinfo is None else dt.astimezone(timezone.utc)


class _StripAuthRedirectHandler(urllib.request.HTTPRedirectHandler):
    """Strip Authorization header when following a redirect to another host."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        new_req = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new_req is None:
            return None
        old_host = (urllib.parse.urlsplit(req.full_url).hostname or "").lower()
        new_host = (urllib.parse.urlsplit(new_req.full_url).hostname or "").lower()
        if old_host != new_host:
            for header_map in (new_req.headers, new_req.unredirected_hdrs):
                for key in list(header_map):
                    if key.lower() == "authorization":
                        del header_map[key]
        return new_req


class GitHubClient:
    """Minimal GitHub REST client that never echoes bearer tokens on error."""

    def __init__(self, token: str, api_base: str = "https://api.github.com"):
        if not token.strip():
            raise RuntimeError("MORINO_REMOTE_SIGNER_TOKEN is required")
        self._token = token.strip()
        self.api_base = api_base.rstrip("/")
        self._opener = urllib.request.build_opener(_StripAuthRedirectHandler())

    def _request(self, method: str, path: str, *, payload: dict | None = None) -> tuple[int, bytes]:
        url = f"{self.api_base}{path}"
        headers = {
            "Authorization": f"Bearer {self._token}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "morino-remote-sign",
        }
        data = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with self._opener.open(req, timeout=60) as resp:
                return resp.status, resp.read()
        except urllib.error.HTTPError as err:
            detail = ""
            try:
                raw_err = err.read()
                if raw_err:
                    msg = json.loads(raw_err.decode("utf-8", errors="replace")).get("message")
                    if isinstance(msg, str) and msg.strip():
                        safe = re.sub(r"https?://\S+", "[redacted-url]", msg.strip())
                        safe = " ".join(safe.split())[:200]
                        detail = f": {safe}"
            except Exception:
                detail = ""
            raise RuntimeError(
                f"GitHub API {method} {path} failed with HTTP {err.code}{detail}"
            ) from None
        except urllib.error.URLError as err:
            raise RuntimeError(
                f"GitHub API {method} {path} network error: {type(err.reason).__name__}"
            ) from None

    def dispatch(self, repo: str, event_type: str, client_payload: dict) -> None:
        validate_repo(repo)
        validate_event_type(event_type)
        if len(client_payload) > MAX_DISPATCH_PAYLOAD_KEYS:
            raise RuntimeError(
                f"repository_dispatch client_payload exceeds {MAX_DISPATCH_PAYLOAD_KEYS} "
                f"top-level properties ({len(client_payload)} supplied)"
            )
        status, _ = self._request(
            "POST",
            f"/repos/{repo}/dispatches",
            payload={"event_type": event_type, "client_payload": client_payload},
        )
        if status not in (200, 201, 202, 204):
            raise RuntimeError(f"Unexpected HTTP {status} from repository_dispatch")

    def list_artifacts(self, repo: str, name: str) -> list[dict]:
        validate_repo(repo)
        encoded = urllib.parse.quote(name, safe="")
        _, raw = self._request("GET", f"/repos/{repo}/actions/artifacts?name={encoded}&per_page=30")
        doc = json.loads(raw.decode("utf-8"))
        return list(doc.get("artifacts") or [])

    def list_dispatch_runs(self, repo: str, created_since_iso: str) -> list[dict]:
        validate_repo(repo)
        created = urllib.parse.quote(f">={created_since_iso}", safe="")
        _, raw = self._request(
            "GET",
            f"/repos/{repo}/actions/runs?event=repository_dispatch&created={created}&per_page=30",
        )
        doc = json.loads(raw.decode("utf-8"))
        return list(doc.get("workflow_runs") or [])

    def get_run(self, repo: str, run_id: int) -> dict:
        validate_repo(repo)
        _, raw = self._request("GET", f"/repos/{repo}/actions/runs/{int(run_id)}")
        return json.loads(raw.decode("utf-8"))

    def download_artifact_zip(self, repo: str, artifact_id: int, dest_path: Path) -> Path:
        validate_repo(repo)
        url = f"{self.api_base}/repos/{repo}/actions/artifacts/{int(artifact_id)}/zip"
        req = urllib.request.Request(
            url,
            headers={
                "Authorization": f"Bearer {self._token}",
                "Accept": "application/vnd.github+json",
                "X-GitHub-Api-Version": "2022-11-28",
                "User-Agent": "morino-remote-sign",
            },
            method="GET",
        )
        try:
            with self._opener.open(req, timeout=300) as resp:
                with dest_path.open("wb") as out:
                    shutil.copyfileobj(resp, out)
        except urllib.error.HTTPError as err:
            raise RuntimeError(
                f"Downloading artifact {artifact_id} failed with HTTP {err.code}"
            ) from None
        except urllib.error.URLError as err:
            raise RuntimeError(
                f"Downloading artifact {artifact_id} network error: {type(err.reason).__name__}"
            ) from None
        return dest_path


def dispatch_and_download(
    client: GitHubClient,
    *,
    signer_repo: str,
    event_type: str,
    client_payload: dict,
    expected_artifact_name: str,
    correlation_id: str,
    dest_zip: Path,
    poll_interval: float = DEFAULT_POLL_INTERVAL,
    timeout_seconds: float = DEFAULT_TIMEOUT_SECONDS,
    sleep_fn=time.sleep,
    clock_fn=lambda: datetime.now(timezone.utc),
) -> tuple[Path, int]:
    dispatched_at = clock_fn() - timedelta(seconds=5)
    created_since_iso = dispatched_at.strftime("%Y-%m-%dT%H:%M:%SZ")
    client.dispatch(signer_repo, event_type, client_payload)
    print(
        f"Dispatched {event_type} to {signer_repo} (correlation_id={correlation_id})",
        flush=True,
    )

    deadline = dispatched_at + timedelta(seconds=timeout_seconds)
    while True:
        artifacts = client.list_artifacts(signer_repo, expected_artifact_name)
        for artifact in artifacts:
            if artifact.get("expired"):
                continue
            created_raw = artifact.get("created_at")
            if not created_raw or _parse_iso_utc(created_raw) < dispatched_at:
                continue
            wf_run = artifact.get("workflow_run") or {}
            run_id = wf_run.get("id")
            if not run_id:
                continue
            run_info = client.get_run(signer_repo, int(run_id))
            if run_info.get("status") == "completed":
                conclusion = run_info.get("conclusion")
                if conclusion != "success":
                    run_url = run_info.get("html_url", f"run {run_id}")
                    raise RuntimeError(
                        f"Remote signer run failed ({conclusion}): {run_url}"
                    )
                client.download_artifact_zip(signer_repo, int(artifact["id"]), dest_zip)
                return dest_zip, int(run_id)

        runs = client.list_dispatch_runs(signer_repo, created_since_iso)
        for run_info in runs:
            title = f"{run_info.get('display_title', '')} {run_info.get('name', '')}"
            if correlation_id not in title:
                continue
            if run_info.get("status") == "completed" and run_info.get("conclusion") != "success":
                run_id = run_info.get("id")
                conclusion = run_info.get("conclusion")
                run_url = run_info.get("html_url", f"run {run_id}")
                raise RuntimeError(
                    f"Remote signer run {run_id} failed ({conclusion}): {run_url}"
                )

        if clock_fn() >= deadline:
            raise RuntimeError(
                f"Timed out waiting for remote signer artifact {expected_artifact_name!r} "
                f"from {signer_repo} (correlation_id={correlation_id})"
            )
        sleep_fn(poll_interval)


def safe_extract_zip(zip_path: Path, dest_dir: Path) -> None:
    dest_dir.mkdir(parents=True, exist_ok=True)
    resolved_root = dest_dir.resolve()
    with zipfile.ZipFile(zip_path, "r") as zf:
        for info in zf.infolist():
            mode = info.external_attr >> 16
            if stat.S_ISLNK(mode):
                raise RuntimeError(f"Refusing symlink entry in archive: {info.filename!r}")
            rel = Path(info.filename)
            if rel.is_absolute() or ".." in rel.parts:
                raise RuntimeError(f"Refusing unsafe path in archive: {info.filename!r}")
            target = (resolved_root / rel).resolve()
            if not target.is_relative_to(resolved_root):
                raise RuntimeError(f"Archive entry escapes destination: {info.filename!r}")
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                with zf.open(info, "r") as src, target.open("wb") as out:
                    shutil.copyfileobj(src, out)


def _load_distribute_module():
    packaging_dir = str(REPO_ROOT / "packaging")
    added = False
    if packaging_dir not in sys.path:
        sys.path.insert(0, packaging_dir)
        added = True
    try:
        spec = importlib.util.spec_from_file_location(
            "morino_distribute_verifier", REPO_ROOT / "packaging/distribute.py"
        )
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module
    finally:
        if added:
            sys.path.remove(packaging_dir)


def _verify_notary_evidence(extracted_dir: Path) -> None:
    for submit_name, log_name in (
        ("notary-submit.json", "notary-log.json"),
        ("notary-app-submit.json", "notary-app-log.json"),
    ):
        submit_path = extracted_dir / submit_name
        log_path = extracted_dir / log_name
        if not submit_path.is_file() or not log_path.is_file():
            raise RuntimeError(f"Missing notary evidence: {submit_name} / {log_name}")
        accepted = json.loads(submit_path.read_text(encoding="utf-8"))
        if accepted.get("status") != "Accepted" or not accepted.get("id"):
            raise RuntimeError(f"Notary evidence not Accepted in {submit_name}")
        json.loads(log_path.read_text(encoding="utf-8"))
    app_sums = extracted_dir / "Morino.app-SHA256SUMS"
    if not app_sums.is_file() or not app_sums.read_text(encoding="utf-8").strip():
        raise RuntimeError("Missing or empty Morino.app-SHA256SUMS")


def verify_and_stage_macos(
    extracted_dir: Path,
    output_dir: Path,
    *,
    unsigned_provenance: dict,
    expected_team_id: str,
    expected_bundle_id: str,
    expected_correlation_id: str,
    expected_unsigned_sha256: str,
    signer_repo: str,
    signer_run_id: int,
    distribute_mod=None,
    run_cmd=None,
) -> dict:
    validate_team_id(expected_team_id)
    validate_bundle_id(expected_bundle_id, "MORINO_BUNDLE_ID")
    validate_sha256(expected_unsigned_sha256, "unsigned_sha256")
    manifest_path = extracted_dir / "remote-sign-manifest.json"
    if not manifest_path.is_file():
        raise RuntimeError("Missing remote-sign-manifest.json in returned macOS artifact")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("correlation_id") != expected_correlation_id:
        raise RuntimeError("Remote macOS manifest correlation_id mismatch")
    if manifest.get("unsigned_sha256") != expected_unsigned_sha256:
        raise RuntimeError("Remote macOS manifest unsigned_sha256 mismatch")
    if manifest.get("team_id") != expected_team_id:
        raise RuntimeError(
            f"Remote macOS manifest team_id mismatch: {manifest.get('team_id')!r} != {expected_team_id!r}"
        )
    if manifest.get("bundle_id") != expected_bundle_id:
        raise RuntimeError(
            f"Remote macOS manifest bundle_id mismatch: {manifest.get('bundle_id')!r} != {expected_bundle_id!r}"
        )

    version = unsigned_provenance["version"]
    dmg_name = f"Morino-{version}-macos-arm64.dmg"
    tar_name = f"Morino-{version}-macos-aarch64.tar.gz"
    dmg_path = extracted_dir / dmg_name
    tar_path = extracted_dir / tar_name
    sums_path = extracted_dir / "SHA256SUMS"
    if not dmg_path.is_file() or not tar_path.is_file() or not sums_path.is_file():
        raise RuntimeError("Returned macOS artifact is missing DMG, tar.gz, or SHA256SUMS")
    sums = parse_checksums(sums_path)
    dmg_sha = sha256_file(dmg_path)
    tar_sha = sha256_file(tar_path)
    if sums.get(dmg_name) != dmg_sha or sums.get(tar_name) != tar_sha:
        raise RuntimeError("Returned macOS artifact SHA256SUMS mismatch")
    _verify_notary_evidence(extracted_dir)

    dist = distribute_mod or _load_distribute_module()
    release_cfg = {"MORINO_EXPECTED_TEAM_ID": expected_team_id}
    exec_cmd = run_cmd or (lambda *args: subprocess.check_output([str(a) for a in args], text=True).strip())

    with tempfile.TemporaryDirectory(prefix="morino-remote-verify-") as tmp:
        tmp_path = Path(tmp)
        tar_extract = tmp_path / "tar"
        tar_extract.mkdir()
        exec_cmd("/usr/bin/tar", "-x", "-p", "-f", tar_path, "-C", tar_extract)
        tar_app = tar_extract / "Morino.app"
        if list(tar_extract.iterdir()) != [tar_app] or tar_app.is_symlink():
            raise RuntimeError("Returned tar.gz must contain exactly one Morino.app bundle")
        dist.verify_layout(tar_app)
        dist.verify_macos_ota_identity(tar_app, expected_bundle_id)
        dist.verify_publisher(tar_app, release_cfg, expected_bundle_id)
        exec_cmd("xcrun", "stapler", "validate", tar_app)
        exec_cmd("spctl", "--assess", "--type", "execute", "--verbose=2", tar_app)

        dist.verify_publisher(dmg_path, release_cfg)
        exec_cmd("xcrun", "stapler", "validate", dmg_path)
        exec_cmd(
            "spctl",
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            "--verbose=2",
            dmg_path,
        )
        mount = tmp_path / "dmg-mount"
        mount.mkdir()
        exec_cmd("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg_path)
        try:
            mounted_app = mount / "Morino.app"
            dist.verify_layout(mounted_app)
            dist.verify_macos_ota_identity(mounted_app, expected_bundle_id)
            dist.verify_publisher(mounted_app, release_cfg, expected_bundle_id)
            exec_cmd("spctl", "--assess", "--type", "execute", "--verbose=2", mounted_app)
        finally:
            exec_cmd("hdiutil", "detach", mount)

    if output_dir.exists() and any(output_dir.iterdir()):
        raise RuntimeError(f"Output directory is not empty: {output_dir}")
    output_dir.mkdir(parents=True, exist_ok=True)
    for name in (dmg_name, tar_name, *MACOS_EVIDENCE_FILES):
        shutil.copy2(extracted_dir / name, output_dir / name)
    (output_dir / "SHA256SUMS").write_text(
        f"{dmg_sha}  {dmg_name}\n{tar_sha}  {tar_name}\n",
        encoding="utf-8",
    )

    provenance = {
        key: value
        for key, value in unsigned_provenance.items()
        if key not in ("unsigned_archive", "unsigned_sha256", "version", "updater_version")
    }
    provenance.update(
        {
            "mode": "formal-release",
            "team_id": expected_team_id,
            "bundle_id": expected_bundle_id,
            "ota_transport": "public-github",
            "artifacts": {dmg_name: dmg_sha, tar_name: tar_sha},
            "signing_transport": "remote-github-actions",
            "remote_signer_repo": signer_repo,
            "remote_signer_run_id": int(signer_run_id),
            "remote_correlation_id": expected_correlation_id,
        }
    )
    (output_dir / "build-provenance.json").write_text(
        json.dumps(provenance, indent=2) + "\n",
        encoding="utf-8",
    )
    return provenance


def verify_and_stage_ios(
    extracted_dir: Path,
    ios_dir: Path,
    *,
    expected_team_id: str,
    expected_bundle_id: str,
    expected_correlation_id: str,
    expected_unsigned_sha256: str,
    expected_short_version: str,
    expected_build_number: str,
    upload_testflight: bool,
    signer_repo: str,
    signer_run_id: int,
    run_cmd=None,
) -> dict:
    validate_team_id(expected_team_id)
    validate_bundle_id(expected_bundle_id, "MORINO_IOS_BUNDLE_ID")
    validate_sha256(expected_unsigned_sha256, "unsigned_sha256")
    manifest_path = extracted_dir / "remote-sign-manifest.json"
    if not manifest_path.is_file():
        raise RuntimeError("Missing remote-sign-manifest.json in returned iOS artifact")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("correlation_id") != expected_correlation_id:
        raise RuntimeError("Remote iOS manifest correlation_id mismatch")
    if manifest.get("unsigned_sha256") != expected_unsigned_sha256:
        raise RuntimeError("Remote iOS manifest unsigned_sha256 mismatch")
    if manifest.get("team_id") != expected_team_id:
        raise RuntimeError(
            f"Remote iOS manifest team_id mismatch: {manifest.get('team_id')!r} != {expected_team_id!r}"
        )
    if manifest.get("bundle_id") != expected_bundle_id:
        raise RuntimeError(
            f"Remote iOS manifest bundle_id mismatch: {manifest.get('bundle_id')!r} != {expected_bundle_id!r}"
        )
    if manifest.get("ios_short_version") != expected_short_version:
        raise RuntimeError("Remote iOS manifest ios_short_version mismatch")
    if str(manifest.get("ios_build_number")) != str(expected_build_number):
        raise RuntimeError("Remote iOS manifest ios_build_number mismatch")
    if upload_testflight:
        if manifest.get("testflight_uploaded") is not True:
            raise RuntimeError("Remote iOS signer did not confirm TestFlight upload")
        tf_log = extracted_dir / "testflight-upload.json"
        if not tf_log.is_file():
            raise RuntimeError("Missing testflight-upload.json in returned iOS artifact")
        json.loads(tf_log.read_text(encoding="utf-8"))

    prov_path = ios_dir / "build-provenance.json"
    provenance = json.loads(prov_path.read_text(encoding="utf-8"))
    version = provenance["version"]
    ipa_name = f"Morino-{version}-ios-arm64.ipa"
    exec_cmd = run_cmd or (
        lambda *args: subprocess.run(
            [str(a) for a in args],
            check=True,
            text=True,
            capture_output=True,
        )
    )

    adhoc_name = manifest.get("adhoc_ipa")
    if adhoc_name:
        if adhoc_name != ipa_name:
            raise RuntimeError(f"Unexpected Ad Hoc IPA filename: {adhoc_name!r}")
        adhoc_path = extracted_dir / adhoc_name
        sums_path = extracted_dir / "SHA256SUMS"
        if not adhoc_path.is_file() or not sums_path.is_file():
            raise RuntimeError("Returned Ad Hoc IPA or SHA256SUMS is missing")
        sums = parse_checksums(sums_path)
        adhoc_sha = sha256_file(adhoc_path)
        if sums.get(adhoc_name) != adhoc_sha:
            raise RuntimeError("Returned Ad Hoc IPA SHA256SUMS mismatch")
        with tempfile.TemporaryDirectory(prefix="morino-ios-verify-") as tmp:
            extract_dir = Path(tmp)
            safe_extract_zip(adhoc_path, extract_dir)
            apps = sorted(p for p in (extract_dir / "Payload").glob("*.app") if p.is_dir())
            if len(apps) != 1:
                raise RuntimeError(f"Expected 1 .app in Ad Hoc IPA, found {len(apps)}")
            app = apps[0]
            with (app / "Info.plist").open("rb") as info_stream:
                info = plistlib.load(info_stream)
            if info.get("CFBundleIdentifier") != expected_bundle_id:
                raise RuntimeError(
                    f"Ad Hoc IPA CFBundleIdentifier mismatch: {info.get('CFBundleIdentifier')!r}"
                )
            exec_cmd("codesign", "--verify", "--deep", "--strict", app)
            details = exec_cmd("codesign", "-dvvv", app)
            combined = f"{details.stdout}\n{details.stderr}" if hasattr(details, "stderr") else str(details)
            if f"TeamIdentifier={expected_team_id}" not in combined:
                raise RuntimeError("Ad Hoc IPA TeamIdentifier does not match expected team")
        shutil.copy2(adhoc_path, ios_dir / ipa_name)
        (ios_dir / "SHA256SUMS").write_text(f"{adhoc_sha}  {ipa_name}\n", encoding="utf-8")
        provenance["signing_mode"] = "remote-signed-adhoc-ipa"
        provenance["artifacts"] = {ipa_name: adhoc_sha}

    provenance.update(
        {
            "team_id": expected_team_id,
            "ios_short_version": expected_short_version,
            "ios_build_number": str(expected_build_number),
            "testflight_uploaded": bool(manifest.get("testflight_uploaded")),
            "signing_transport": "remote-github-actions",
            "remote_signer_repo": signer_repo,
            "remote_signer_run_id": int(signer_run_id),
            "remote_correlation_id": expected_correlation_id,
        }
    )
    prov_path.write_text(json.dumps(provenance, indent=2) + "\n", encoding="utf-8")
    return provenance


def _required_env(name: str) -> str:
    value = os.environ.get(name, "").strip()
    if not value:
        raise RuntimeError(f"Required environment variable is missing: {name}")
    return value


def _common_remote_config(platform_name: str) -> dict:
    signer_repo = validate_repo(_required_env("MORINO_REMOTE_SIGNER_REPO"))
    event_type = validate_event_type(
        os.environ.get("MORINO_REMOTE_SIGNER_EVENT", "") or DEFAULT_EVENT_TYPE
    )
    signer_token = _required_env("MORINO_REMOTE_SIGNER_TOKEN")
    team_id = validate_team_id(_required_env("MORINO_EXPECTED_TEAM_ID"))
    bucket = _required_env("MORINO_R2_CACHE_BUCKET")
    endpoint = _required_env("MORINO_R2_CACHE_ENDPOINT")
    access_key = _required_env("AWS_ACCESS_KEY_ID")
    secret_key = _required_env("AWS_SECRET_ACCESS_KEY")
    timeout_raw = os.environ.get("MORINO_REMOTE_SIGN_TIMEOUT_SECONDS", "").strip()
    timeout_seconds = float(timeout_raw) if timeout_raw else float(DEFAULT_TIMEOUT_SECONDS)
    run_id = os.environ.get("GITHUB_RUN_ID", "0")
    run_attempt = os.environ.get("GITHUB_RUN_ATTEMPT", "1")
    commit = _required_env("RELEASE_COMMIT")
    correlation_id = build_correlation_id(platform_name, run_id, run_attempt, commit)
    return {
        "signer_repo": signer_repo,
        "event_type": event_type,
        "signer_token": signer_token,
        "team_id": team_id,
        "bucket": bucket,
        "endpoint": endpoint,
        "access_key": access_key,
        "secret_key": secret_key,
        "timeout_seconds": timeout_seconds,
        "correlation_id": correlation_id,
        "commit": commit,
        "version": _required_env("RELEASE_VERSION"),
        "channel": _required_env("RELEASE_CHANNEL"),
        "identity": _required_env("RELEASE_IDENTITY"),
        "tag": _required_env("RELEASE_TAG"),
    }


def run_macos(unsigned_dir: Path, output_dir: Path) -> None:
    cfg = _common_remote_config("macos")
    raw_bundle_id = (
        os.environ.get("MORINO_DESKTOP_BUNDLE_ID", "").strip()
        or _required_env("MORINO_BUNDLE_ID")
    )
    bundle_id = validate_bundle_id(raw_bundle_id, "MORINO_DESKTOP_BUNDLE_ID")
    unsigned_prov = json.loads((unsigned_dir / "unsigned-provenance.json").read_text(encoding="utf-8"))
    archive_name = unsigned_prov["unsigned_archive"]
    archive_path = unsigned_dir / archive_name
    unsigned_sha = validate_sha256(sha256_file(archive_path), "unsigned_sha256")
    if unsigned_prov.get("unsigned_sha256") != unsigned_sha:
        raise RuntimeError("unsigned-provenance.json unsigned_sha256 mismatch")

    artifact_name = f"signed-{cfg['correlation_id']}"
    object_key, presigned_url = stage_to_r2(
        archive_path,
        bucket=cfg["bucket"],
        endpoint=cfg["endpoint"],
        access_key=cfg["access_key"],
        secret_key=cfg["secret_key"],
        correlation_id=cfg["correlation_id"],
    )
    try:
        payload = {
            "platform": "macos",
            "correlation_id": cfg["correlation_id"],
            "source_repo": SOURCE_REPO,
            "version": cfg["version"],
            "bundle_id": bundle_id,
            "team_id": cfg["team_id"],
            "unsigned_url": presigned_url,
            "unsigned_sha256": unsigned_sha,
            "expected_artifact_name": artifact_name,
        }
        client = GitHubClient(cfg["signer_token"])
        with tempfile.TemporaryDirectory(prefix="morino-remote-mac-") as tmp:
            tmp_path = Path(tmp)
            zip_path, signer_run_id = dispatch_and_download(
                client,
                signer_repo=cfg["signer_repo"],
                event_type=cfg["event_type"],
                client_payload=payload,
                expected_artifact_name=artifact_name,
                correlation_id=cfg["correlation_id"],
                dest_zip=tmp_path / "signed.zip",
                timeout_seconds=cfg["timeout_seconds"],
            )
            extracted = tmp_path / "extracted"
            safe_extract_zip(zip_path, extracted)
            verify_and_stage_macos(
                extracted,
                output_dir,
                unsigned_provenance=unsigned_prov,
                expected_team_id=cfg["team_id"],
                expected_bundle_id=bundle_id,
                expected_correlation_id=cfg["correlation_id"],
                expected_unsigned_sha256=unsigned_sha,
                signer_repo=cfg["signer_repo"],
                signer_run_id=signer_run_id,
            )
    finally:
        delete_from_r2(
            object_key,
            bucket=cfg["bucket"],
            endpoint=cfg["endpoint"],
            access_key=cfg["access_key"],
            secret_key=cfg["secret_key"],
        )


def run_ios(ios_dir: Path) -> None:
    cfg = _common_remote_config("ios")
    raw_bundle_id = (
        os.environ.get("MORINO_IOS_BUNDLE_ID", "").strip()
        or os.environ.get("MORINO_MOBILE_BUNDLE_ID", "").strip()
        or _required_env("MORINO_BUNDLE_ID")
    )
    bundle_id = validate_bundle_id(raw_bundle_id, "MORINO_IOS_BUNDLE_ID")
    upload_tf_raw = os.environ.get("MORINO_IOS_UPLOAD_TESTFLIGHT", "true").strip().lower()
    upload_testflight = upload_tf_raw not in ("0", "false", "no")
    ios_build_number = compute_ios_build_number(
        cfg["channel"],
        cfg["tag"],
        os.environ.get("GITHUB_RUN_NUMBER", ""),
    )
    prov = json.loads((ios_dir / "build-provenance.json").read_text(encoding="utf-8"))
    ipa_name = f"Morino-{prov['version']}-ios-arm64.ipa"
    ipa_path = ios_dir / ipa_name
    unsigned_sha = validate_sha256(sha256_file(ipa_path), "unsigned_sha256")
    if prov.get("artifacts", {}).get(ipa_name) != unsigned_sha:
        raise RuntimeError("iOS build-provenance.json artifact digest mismatch")

    artifact_name = f"signed-{cfg['correlation_id']}"
    object_key, presigned_url = stage_to_r2(
        ipa_path,
        bucket=cfg["bucket"],
        endpoint=cfg["endpoint"],
        access_key=cfg["access_key"],
        secret_key=cfg["secret_key"],
        correlation_id=cfg["correlation_id"],
    )
    try:
        payload = {
            "platform": "ios",
            "correlation_id": cfg["correlation_id"],
            "source_repo": SOURCE_REPO,
            "version": prov["version"],
            "bundle_id": bundle_id,
            "team_id": cfg["team_id"],
            "unsigned_url": presigned_url,
            "unsigned_sha256": unsigned_sha,
            "expected_artifact_name": artifact_name,
            "ios": {
                "short_version": prov["version"],
                "build_number": ios_build_number,
                "upload_testflight": upload_testflight,
            },
        }
        client = GitHubClient(cfg["signer_token"])
        with tempfile.TemporaryDirectory(prefix="morino-remote-ios-") as tmp:
            tmp_path = Path(tmp)
            zip_path, signer_run_id = dispatch_and_download(
                client,
                signer_repo=cfg["signer_repo"],
                event_type=cfg["event_type"],
                client_payload=payload,
                expected_artifact_name=artifact_name,
                correlation_id=cfg["correlation_id"],
                dest_zip=tmp_path / "signed.zip",
                timeout_seconds=cfg["timeout_seconds"],
            )
            extracted = tmp_path / "extracted"
            safe_extract_zip(zip_path, extracted)
            verify_and_stage_ios(
                extracted,
                ios_dir,
                expected_team_id=cfg["team_id"],
                expected_bundle_id=bundle_id,
                expected_correlation_id=cfg["correlation_id"],
                expected_unsigned_sha256=unsigned_sha,
                expected_short_version=prov["version"],
                expected_build_number=ios_build_number,
                upload_testflight=upload_testflight,
                signer_repo=cfg["signer_repo"],
                signer_run_id=signer_run_id,
            )
    finally:
        delete_from_r2(
            object_key,
            bucket=cfg["bucket"],
            endpoint=cfg["endpoint"],
            access_key=cfg["access_key"],
            secret_key=cfg["secret_key"],
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    mac_parser = sub.add_parser("macos")
    mac_parser.add_argument("--unsigned-dir", type=Path, required=True)
    mac_parser.add_argument("--output-dir", type=Path, required=True)
    ios_parser = sub.add_parser("ios")
    ios_parser.add_argument("--ios-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.command == "macos":
        run_macos(args.unsigned_dir, args.output_dir)
    elif args.command == "ios":
        run_ios(args.ios_dir)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print(
            str(error) if isinstance(error, RuntimeError) else f"Remote signing failed: {type(error).__name__}",
            file=sys.stderr,
        )
        raise SystemExit(1)
