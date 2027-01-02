"""Unit tests for remote_sign.py and static contracts for sign-morino.yml."""

from __future__ import annotations

from datetime import datetime, timezone
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import stat
import subprocess
import tarfile
import tempfile
import types
import unittest
from unittest.mock import patch
import urllib.request
import zipfile

WORKFLOWS_DIR = Path(__file__).parent
REPO_ROOT = WORKFLOWS_DIR.parents[1]


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


remote_sign = load_module("remote_sign", WORKFLOWS_DIR / "remote_sign.py")
macos_release = load_module("macos_release_for_remote", WORKFLOWS_DIR / "macos_release.py")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class ValidatorTests(unittest.TestCase):
    def test_validators_accept_valid_and_reject_invalid_values(self):
        self.assertEqual(remote_sign.validate_repo("alice/morino-signer"), "alice/morino-signer")
        self.assertEqual(remote_sign.validate_event_type("sign-morino-release"), "sign-morino-release")
        self.assertEqual(remote_sign.validate_team_id("ABCDE12345"), "ABCDE12345")
        self.assertEqual(remote_sign.validate_bundle_id("app.morino.desktop"), "app.morino.desktop")
        self.assertEqual(remote_sign.validate_sha256("a" * 64), "a" * 64)

        for fn, bad in (
            (remote_sign.validate_repo, "alice/repo/extra"),
            (remote_sign.validate_event_type, "bad event!"),
            (remote_sign.validate_team_id, "short"),
            (remote_sign.validate_team_id, "abcde12345"),
            (remote_sign.validate_bundle_id, "not_a_bundle"),
            (remote_sign.validate_sha256, "zz" * 32),
        ):
            with self.assertRaises(RuntimeError):
                fn(bad)

    def test_compute_ios_build_number_for_nightly_and_stable(self):
        self.assertEqual(
            remote_sign.compute_ios_build_number(
                "nightly", "nightly-202701020512-710d22f79de0", "42"
            ),
            "202701020512",
        )
        self.assertEqual(
            remote_sign.compute_ios_build_number("stable", "v0.1.0", "17"),
            "17",
        )
        with self.assertRaises(RuntimeError):
            remote_sign.compute_ios_build_number("nightly", "v0.1.0", "1")
        fallback = remote_sign.compute_ios_build_number("stable", "v0.1.0", "")
        self.assertEqual(len(fallback), 12)
        self.assertTrue(fallback.isdigit())


class R2AndHttpTests(unittest.TestCase):
    def test_stage_to_r2_validates_host_and_cleans_up_on_presign_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "unsigned.tar.gz"
            archive.write_bytes(b"payload")
            calls = []

            def fake_ok(cmd, env):
                calls.append(cmd)
                if "presign" in cmd:
                    return "https://bucket.acct.r2.cloudflarestorage.com/remote-sign/v1/cid/unsigned.tar.gz?sig=1"
                return ""

            key, url = remote_sign.stage_to_r2(
                archive,
                bucket="bucket",
                endpoint="https://acct.r2.cloudflarestorage.com",
                access_key="ak",
                secret_key="sk",
                correlation_id="morino-macos-1-1-abcdef123456",
                run_cmd=fake_ok,
            )
            self.assertEqual(key, "remote-sign/v1/morino-macos-1-1-abcdef123456/unsigned.tar.gz")
            self.assertTrue(url.startswith("https://bucket.acct.r2.cloudflarestorage.com/"))

            rm_calls = []

            def fake_bad_host(cmd, env):
                if "presign" in cmd:
                    return "https://evil.example.com/payload"
                if "rm" in cmd:
                    rm_calls.append(cmd)
                return ""

            with self.assertRaises(RuntimeError):
                remote_sign.stage_to_r2(
                    archive,
                    bucket="bucket",
                    endpoint="https://acct.r2.cloudflarestorage.com",
                    access_key="ak",
                    secret_key="sk",
                    correlation_id="morino-macos-1-1-abcdef123456",
                    run_cmd=fake_bad_host,
                )
            self.assertEqual(len(rm_calls), 1)
            self.assertIn("rm", rm_calls[0])

    def test_run_macos_deletes_r2_object_even_when_dispatch_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            unsigned_dir = root / "unsigned"
            unsigned_dir.mkdir()
            archive = unsigned_dir / "Morino-0.1.0-macos-arm64-unsigned-app.tar.gz"
            archive.write_bytes(b"unsigned")
            digest = sha256_bytes(b"unsigned")
            (unsigned_dir / "unsigned-provenance.json").write_text(
                json.dumps(
                    {
                        "source_commit": "abcdef1234567890",
                        "source_dirty": False,
                        "target": "darwin-arm64",
                        "version": "0.1.0",
                        "unsigned_archive": archive.name,
                        "unsigned_sha256": digest,
                    }
                )
            )
            env = {
                "MORINO_REMOTE_SIGNER_REPO": "alice/morino-signer",
                "MORINO_REMOTE_SIGNER_TOKEN": "tok",
                "MORINO_EXPECTED_TEAM_ID": "ABCDE12345",
                "MORINO_BUNDLE_ID": "app.morino.desktop",
                "MORINO_R2_CACHE_BUCKET": "bucket",
                "MORINO_R2_CACHE_ENDPOINT": "https://acct.r2.cloudflarestorage.com",
                "AWS_ACCESS_KEY_ID": "ak",
                "AWS_SECRET_ACCESS_KEY": "sk",
                "RELEASE_COMMIT": "abcdef1234567890",
                "RELEASE_VERSION": "0.1.0",
                "RELEASE_CHANNEL": "nightly",
                "RELEASE_IDENTITY": "0.1.0-nightly.202701020512",
                "RELEASE_TAG": "nightly-202701020512-abcdef123456",
                "GITHUB_RUN_ID": "99",
                "GITHUB_RUN_ATTEMPT": "1",
            }
            with (
                patch.dict(os.environ, env, clear=True),
                patch.object(
                    remote_sign,
                    "stage_to_r2",
                    return_value=("remote-sign/v1/cid/unsigned.tar.gz", "https://acct.r2.cloudflarestorage.com/x"),
                ),
                patch.object(
                    remote_sign, "dispatch_and_download", side_effect=RuntimeError("boom")
                ),
                patch.object(remote_sign, "delete_from_r2") as delete_mock,
            ):
                with self.assertRaisesRegex(RuntimeError, "boom"):
                    remote_sign.run_macos(unsigned_dir, root / "out")
            delete_mock.assert_called_once()

    def test_run_macos_and_ios_resolve_bundle_id_env_precedence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            unsigned_dir = root / "unsigned"
            unsigned_dir.mkdir()
            archive = unsigned_dir / "Morino-0.1.0-macos-arm64-unsigned-app.tar.gz"
            archive.write_bytes(b"unsigned")
            mac_sha = sha256_bytes(b"unsigned")
            (unsigned_dir / "unsigned-provenance.json").write_text(
                json.dumps(
                    {
                        "source_commit": "abcdef1234567890",
                        "source_dirty": False,
                        "target": "darwin-arm64",
                        "version": "0.1.0",
                        "unsigned_archive": archive.name,
                        "unsigned_sha256": mac_sha,
                    }
                )
            )
            ios_dir = root / "ios"
            ios_dir.mkdir()
            ipa = ios_dir / "Morino-0.1.0-ios-arm64.ipa"
            ipa.write_bytes(b"unsigned-ipa")
            ios_sha = sha256_bytes(b"unsigned-ipa")
            (ios_dir / "build-provenance.json").write_text(
                json.dumps(
                    {
                        "source_commit": "abcdef1234567890",
                        "target": "ios-arm64",
                        "version": "0.1.0",
                        "artifacts": {ipa.name: ios_sha},
                    }
                )
            )
            base_env = {
                "MORINO_REMOTE_SIGNER_REPO": "alice/morino-signer",
                "MORINO_REMOTE_SIGNER_TOKEN": "tok",
                "MORINO_EXPECTED_TEAM_ID": "ABCDE12345",
                "MORINO_R2_CACHE_BUCKET": "bucket",
                "MORINO_R2_CACHE_ENDPOINT": "https://acct.r2.cloudflarestorage.com",
                "AWS_ACCESS_KEY_ID": "ak",
                "AWS_SECRET_ACCESS_KEY": "sk",
                "RELEASE_COMMIT": "abcdef1234567890",
                "RELEASE_VERSION": "0.1.0",
                "RELEASE_CHANNEL": "nightly",
                "RELEASE_IDENTITY": "0.1.0-nightly.202701020512",
                "RELEASE_TAG": "nightly-202701020512-abcdef123456",
                "GITHUB_RUN_ID": "99",
                "GITHUB_RUN_ATTEMPT": "1",
            }
            seen = []

            def fake_dispatch(client, *, client_payload, dest_zip, **kwargs):
                seen.append(client_payload)
                with zipfile.ZipFile(dest_zip, "w") as zf:
                    zf.writestr("placeholder", "ok")
                return dest_zip, 1

            with (
                patch.dict(
                    os.environ,
                    {
                        **base_env,
                        "MORINO_DESKTOP_BUNDLE_ID": "com.example.desk",
                        "MORINO_MOBILE_BUNDLE_ID": "com.example.mob",
                    },
                    clear=True,
                ),
                patch.object(
                    remote_sign,
                    "stage_to_r2",
                    return_value=("remote-sign/v1/cid/x", "https://acct.r2.cloudflarestorage.com/x"),
                ),
                patch.object(remote_sign, "dispatch_and_download", side_effect=fake_dispatch),
                patch.object(remote_sign, "verify_and_stage_macos", return_value={}),
                patch.object(remote_sign, "verify_and_stage_ios", return_value={}),
                patch.object(remote_sign, "delete_from_r2"),
            ):
                remote_sign.run_macos(unsigned_dir, root / "out")
                remote_sign.run_ios(ios_dir)

            self.assertEqual(len(seen), 2)
            mac_payload, ios_payload = seen
            self.assertLessEqual(len(mac_payload), remote_sign.MAX_DISPATCH_PAYLOAD_KEYS)
            self.assertEqual(
                set(mac_payload.keys()),
                {
                    "platform",
                    "correlation_id",
                    "source_repo",
                    "version",
                    "bundle_id",
                    "team_id",
                    "unsigned_url",
                    "unsigned_sha256",
                    "expected_artifact_name",
                },
            )
            self.assertEqual(mac_payload["platform"], "macos")
            self.assertEqual(mac_payload["bundle_id"], "com.example.desk")
            self.assertLessEqual(len(ios_payload), remote_sign.MAX_DISPATCH_PAYLOAD_KEYS)
            self.assertEqual(
                set(ios_payload.keys()),
                {
                    "platform",
                    "correlation_id",
                    "source_repo",
                    "version",
                    "bundle_id",
                    "team_id",
                    "unsigned_url",
                    "unsigned_sha256",
                    "expected_artifact_name",
                    "ios",
                },
            )
            self.assertEqual(ios_payload["platform"], "ios")
            self.assertEqual(ios_payload["bundle_id"], "com.example.mob")
            self.assertEqual(
                ios_payload["ios"],
                {
                    "short_version": "0.1.0",
                    "build_number": "202701020512",
                    "upload_testflight": True,
                },
            )

    def test_dispatch_rejects_more_than_ten_top_level_payload_keys(self):
        client = remote_sign.GitHubClient("tok")
        oversized = {f"k{i}": i for i in range(11)}
        with patch.object(client, "_request") as mock_req:
            with self.assertRaisesRegex(RuntimeError, "10 top-level properties"):
                client.dispatch("alice/morino-signer", "sign-morino-release", oversized)
            mock_req.assert_not_called()

    def test_redirect_handler_strips_auth_across_hosts_only(self):
        handler = remote_sign._StripAuthRedirectHandler()
        orig = urllib.request.Request(
            "https://api.github.com/repos/a/b/actions/artifacts/1/zip",
            headers={"Authorization": "Bearer secret", "Accept": "application/json"},
        )
        same_host = handler.redirect_request(
            orig, None, 302, "Found", {}, "https://api.github.com/other"
        )
        assert same_host is not None
        self.assertIn("Authorization", same_host.headers)

        cross_host = handler.redirect_request(
            orig, None, 302, "Found", {}, "https://productionresultssa.blob.core.windows.net/blob?sas=1"
        )
        assert cross_host is not None
        self.assertFalse(any(k.lower() == "authorization" for k in cross_host.headers))
        self.assertFalse(any(k.lower() == "authorization" for k in cross_host.unredirected_hdrs))


class DispatchAndArchiveTests(unittest.TestCase):
    def test_dispatch_and_download_happy_path_and_fast_fail(self):
        now = datetime(2027, 1, 2, 12, 0, 0, tzinfo=timezone.utc)

        class FakeClient:
            def __init__(self, artifacts, runs, run_info):
                self.artifacts = artifacts
                self.runs = runs
                self.run_info = run_info
                self.dispatched = []

            def dispatch(self, repo, event_type, client_payload):
                self.dispatched.append((repo, event_type, client_payload))

            def list_artifacts(self, repo, name):
                return self.artifacts

            def list_dispatch_runs(self, repo, created_since_iso):
                return self.runs

            def get_run(self, repo, run_id):
                return self.run_info

            def download_artifact_zip(self, repo, artifact_id, dest_path):
                dest_path.write_bytes(b"zip-bytes")
                return dest_path

        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "signed.zip"
            client = FakeClient(
                artifacts=[
                    {
                        "id": 77,
                        "expired": False,
                        "created_at": "2027-01-02T12:00:10Z",
                        "workflow_run": {"id": 500},
                    }
                ],
                runs=[],
                run_info={"id": 500, "status": "completed", "conclusion": "success"},
            )
            out, run_id = remote_sign.dispatch_and_download(
                client,
                signer_repo="alice/morino-signer",
                event_type="sign-morino-release",
                client_payload={"platform": "macos"},
                expected_artifact_name="signed-cid",
                correlation_id="cid",
                dest_zip=dest,
                clock_fn=lambda: now,
                sleep_fn=lambda _: None,
            )
            self.assertEqual(out, dest)
            self.assertEqual(run_id, 500)
            self.assertEqual(dest.read_bytes(), b"zip-bytes")

            failing = FakeClient(
                artifacts=[],
                runs=[
                    {
                        "id": 501,
                        "display_title": "Sign Morino (macos / cid-fail)",
                        "status": "completed",
                        "conclusion": "failure",
                        "html_url": "https://github.com/alice/morino-signer/actions/runs/501",
                    }
                ],
                run_info={},
            )
            with self.assertRaisesRegex(RuntimeError, "failure"):
                remote_sign.dispatch_and_download(
                    failing,
                    signer_repo="alice/morino-signer",
                    event_type="sign-morino-release",
                    client_payload={"platform": "macos"},
                    expected_artifact_name="signed-cid-fail",
                    correlation_id="cid-fail",
                    dest_zip=dest,
                    clock_fn=lambda: now,
                    sleep_fn=lambda _: None,
                )

    def test_safe_extract_zip_rejects_traversal_and_symlinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            traversal_zip = root / "traversal.zip"
            with zipfile.ZipFile(traversal_zip, "w") as zf:
                zf.writestr("../escape.txt", "bad")
            with self.assertRaisesRegex(RuntimeError, "unsafe path"):
                remote_sign.safe_extract_zip(traversal_zip, root / "out1")

            symlink_zip = root / "symlink.zip"
            with zipfile.ZipFile(symlink_zip, "w") as zf:
                info = zipfile.ZipInfo("link")
                info.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(info, "/etc/passwd")
            with self.assertRaisesRegex(RuntimeError, "symlink"):
                remote_sign.safe_extract_zip(symlink_zip, root / "out2")


class VerifyAndStageTests(unittest.TestCase):
    def _build_macos_extracted(self, root: Path, *, team="ABCDE12345", bundle="app.morino.desktop", status="Accepted"):
        extracted = root / "extracted"
        extracted.mkdir()
        dmg_name = "Morino-0.1.0-macos-arm64.dmg"
        tar_name = "Morino-0.1.0-macos-aarch64.tar.gz"
        dmg_bytes = b"signed-dmg"
        (extracted / dmg_name).write_bytes(dmg_bytes)

        tar_path = extracted / tar_name
        with tarfile.open(tar_path, "w:gz") as tf:
            dir_info = tarfile.TarInfo("Morino.app")
            dir_info.type = tarfile.DIRTYPE
            tf.addfile(dir_info)
            bin_info = tarfile.TarInfo("Morino.app/Contents/MacOS/Morino")
            bin_data = b"mach-o"
            bin_info.size = len(bin_data)
            bin_info.mode = 0o755
            tf.addfile(bin_info, io.BytesIO(bin_data))

        dmg_sha = sha256_bytes(dmg_bytes)
        tar_sha = remote_sign.sha256_file(tar_path)
        (extracted / "SHA256SUMS").write_text(f"{dmg_sha}  {dmg_name}\n{tar_sha}  {tar_name}\n")
        (extracted / "Morino.app-SHA256SUMS").write_text("abc  Contents/MacOS/Morino\n")
        (extracted / "notary-submit.json").write_text(json.dumps({"status": status, "id": "sub-dmg"}))
        (extracted / "notary-log.json").write_text("{}")
        (extracted / "notary-app-submit.json").write_text(json.dumps({"status": status, "id": "sub-app"}))
        (extracted / "notary-app-log.json").write_text("{}")
        (extracted / "remote-sign-manifest.json").write_text(
            json.dumps(
                {
                    "correlation_id": "morino-macos-1-1-abcdef123456",
                    "unsigned_sha256": "1" * 64,
                    "team_id": team,
                    "bundle_id": bundle,
                    "version": "0.1.0",
                }
            )
        )
        return extracted

    def test_verify_and_stage_macos_passes_macos_release_candidate_gate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            extracted = self._build_macos_extracted(root)
            out_dir = root / "release-candidate"
            fake_dist = types.SimpleNamespace(
                verify_layout=lambda p: None,
                verify_macos_ota_identity=lambda p, b: None,
                verify_publisher=lambda p, cfg, b=None: None,
            )
            calls = []

            def fake_cmd(*args):
                calls.append(args)
                if args[0] == "/usr/bin/tar":
                    return subprocess.check_output([str(a) for a in args], text=True).strip()
                return ""

            unsigned_prov = {
                "source_commit": "abcdef1234567890",
                "source_dirty": False,
                "target": "darwin-arm64",
                "version": "0.1.0",
                "unsigned_archive": "Morino-0.1.0-macos-arm64-unsigned-app.tar.gz",
                "unsigned_sha256": "1" * 64,
                "ota_transport": "public-github",
            }
            prov = remote_sign.verify_and_stage_macos(
                extracted,
                out_dir,
                unsigned_provenance=unsigned_prov,
                expected_team_id="ABCDE12345",
                expected_bundle_id="app.morino.desktop",
                expected_correlation_id="morino-macos-1-1-abcdef123456",
                expected_unsigned_sha256="1" * 64,
                signer_repo="alice/morino-signer",
                signer_run_id=42,
                distribute_mod=fake_dist,
                run_cmd=fake_cmd,
            )
            self.assertEqual(prov["signing_transport"], "remote-github-actions")
            self.assertEqual(prov["remote_signer_run_id"], 42)
            self.assertFalse((out_dir / "remote-sign-manifest.json").exists())
            self.assertTrue(any(c[:2] == ("hdiutil", "detach") for c in calls))

            prev_cwd = Path.cwd()
            os.chdir(root)
            try:
                with patch.dict(
                    os.environ,
                    {"RELEASE_VERSION": "0.1.0", "RELEASE_COMMIT": "abcdef1234567890"},
                ):
                    macos_release.candidate()
            finally:
                os.chdir(prev_cwd)

    def test_verify_and_stage_macos_rejects_mismatched_team_or_bad_notary(self):
        fake_dist = types.SimpleNamespace(
            verify_layout=lambda p: None,
            verify_macos_ota_identity=lambda p, b: None,
            verify_publisher=lambda p, cfg, b=None: None,
        )
        unsigned_prov = {"source_commit": "abcdef1234567890", "source_dirty": False, "version": "0.1.0"}
        for label, kwargs in (
            ("team", {"team": "WRONG12345"}),
            ("notary", {"status": "Invalid"}),
            ("bundle", {"bundle": "com.evil.app"}),
        ):
            with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                extracted = self._build_macos_extracted(root, **kwargs)
                with self.assertRaises(RuntimeError):
                    remote_sign.verify_and_stage_macos(
                        extracted,
                        root / "out",
                        unsigned_provenance=unsigned_prov,
                        expected_team_id="ABCDE12345",
                        expected_bundle_id="app.morino.desktop",
                        expected_correlation_id="morino-macos-1-1-abcdef123456",
                        expected_unsigned_sha256="1" * 64,
                        signer_repo="alice/morino-signer",
                        signer_run_id=42,
                        distribute_mod=fake_dist,
                        run_cmd=lambda *a: "",
                    )

    def test_verify_and_stage_ios_testflight_only_and_adhoc_ipa(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ios_dir = root / "ios"
            ios_dir.mkdir()
            ipa_name = "Morino-0.1.0-ios-arm64.ipa"
            orig_ipa = ios_dir / ipa_name
            orig_ipa.write_bytes(b"unsigned-ipa")
            orig_sha = sha256_bytes(b"unsigned-ipa")
            (ios_dir / "SHA256SUMS").write_text(f"{orig_sha}  {ipa_name}\n")
            (ios_dir / "build-provenance.json").write_text(
                json.dumps(
                    {
                        "target": "ios-arm64",
                        "version": "0.1.0",
                        "signing_mode": "unsigned-ipa",
                        "artifacts": {ipa_name: orig_sha},
                    }
                )
            )
            extracted = root / "extracted"
            extracted.mkdir()
            (extracted / "testflight-upload.json").write_text('{"success": true}')
            (extracted / "remote-sign-manifest.json").write_text(
                json.dumps(
                    {
                        "correlation_id": "morino-ios-1-1-abcdef123456",
                        "unsigned_sha256": orig_sha,
                        "team_id": "ABCDE12345",
                        "bundle_id": "app.morino.mobile",
                        "ios_short_version": "0.1.0",
                        "ios_build_number": "202701020512",
                        "testflight_uploaded": True,
                        "adhoc_ipa": None,
                    }
                )
            )
            prov = remote_sign.verify_and_stage_ios(
                extracted,
                ios_dir,
                expected_team_id="ABCDE12345",
                expected_bundle_id="app.morino.mobile",
                expected_correlation_id="morino-ios-1-1-abcdef123456",
                expected_unsigned_sha256=orig_sha,
                expected_short_version="0.1.0",
                expected_build_number="202701020512",
                upload_testflight=True,
                signer_repo="alice/morino-signer",
                signer_run_id=88,
            )
            self.assertTrue(prov["testflight_uploaded"])
            self.assertEqual(prov["signing_mode"], "unsigned-ipa")
            self.assertEqual(orig_ipa.read_bytes(), b"unsigned-ipa")

            # Now simulate an Ad Hoc signed IPA returned alongside TestFlight upload.
            adhoc_path = extracted / ipa_name
            with zipfile.ZipFile(adhoc_path, "w") as zf:
                zf.writestr(
                    "Payload/Morino.app/Info.plist",
                    plistlib.dumps({"CFBundleIdentifier": "app.morino.mobile"}),
                )
            adhoc_sha = remote_sign.sha256_file(adhoc_path)
            (extracted / "SHA256SUMS").write_text(f"{adhoc_sha}  {ipa_name}\n")
            manifest = json.loads((extracted / "remote-sign-manifest.json").read_text())
            manifest["adhoc_ipa"] = ipa_name
            (extracted / "remote-sign-manifest.json").write_text(json.dumps(manifest))

            def fake_codesign(*args):
                if "-dvvv" in args:
                    return subprocess.CompletedProcess(
                        args, 0, "", "TeamIdentifier=ABCDE12345\n"
                    )
                return subprocess.CompletedProcess(args, 0, "", "")

            prov2 = remote_sign.verify_and_stage_ios(
                extracted,
                ios_dir,
                expected_team_id="ABCDE12345",
                expected_bundle_id="app.morino.mobile",
                expected_correlation_id="morino-ios-1-1-abcdef123456",
                expected_unsigned_sha256=orig_sha,
                expected_short_version="0.1.0",
                expected_build_number="202701020512",
                upload_testflight=True,
                signer_repo="alice/morino-signer",
                signer_run_id=89,
                run_cmd=fake_codesign,
            )
            self.assertEqual(prov2["signing_mode"], "remote-signed-adhoc-ipa")
            self.assertEqual(prov2["artifacts"], {ipa_name: adhoc_sha})
            self.assertEqual(
                (ios_dir / "SHA256SUMS").read_text(),
                f"{adhoc_sha}  {ipa_name}\n",
            )


class SignerTemplateContractTests(unittest.TestCase):
    def test_signer_workflow_template_enforces_security_and_evidence_contracts(self):
        template = (REPO_ROOT / "packaging/remote-signer/sign-morino.yml").read_text(
            encoding="utf-8"
        )
        for required in (
            "permissions: {}",
            "repository_dispatch:",
            "sign-morino-release",
            "if: always()",
            "unsigned_sha256",
            "notarytool",
            "stapler",
            "altool",
            "ITSAppUsesNonExemptEncryption",
            "remote-sign-manifest.json",
            "{evidence}-submit.json",
            '"notary-app"',
            '"notary"',
            'p.get("ios")',
            "testflight-upload.json",
        ):
            self.assertIn(required, template)
        self.assertNotIn("pull_request:", template)


if __name__ == "__main__":
    unittest.main()
