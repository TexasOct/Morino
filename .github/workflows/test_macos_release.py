"""CI gate tests; mocks are never signing or notarization evidence."""

import hashlib
import importlib.util
import json
import os
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "macos_release", Path(__file__).with_name("macos_release.py")
)
assert SPEC is not None and SPEC.loader is not None
ci = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ci)


class ReleaseGates(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.env = patch.dict(
            os.environ,
            {
                "RUNNER_TEMP": str(self.root),
                "GITHUB_RUN_ID": "123",
                "GITHUB_RUN_ATTEMPT": "1",
            },
            clear=True,
        )
        self.env.start()
        self.addCleanup(self.env.stop)

    def test_cleanup_absent_is_noop(self):
        with patch.object(ci, "run") as run:
            ci.cleanup()
        run.assert_not_called()

    def test_cleanup_restores_search_and_deletes_owned_files_on_failure(self):
        owned = ci.credential_dir()
        owned.mkdir()
        (owned / "search-changed").touch()
        (owned / "search-list.json").write_text(json.dumps(["original.keychain"]))
        for name in ("certificate.p12", "notary.p8", "signing.keychain-db"):
            (owned / name).write_text("fixture")
        other = self.root / "unrelated"
        other.write_text("preserve")
        with (
            patch.object(ci, "run", side_effect=RuntimeError("mock")) as run,
            self.assertRaises(RuntimeError),
        ):
            ci.cleanup()
        self.assertEqual(
            run.call_args_list[0].args,
            ("security", "list-keychains", "-d", "user", "-s", "original.keychain"),
        )
        self.assertEqual(len(run.call_args_list), 2)
        self.assertFalse(owned.exists())
        self.assertTrue(other.exists())

    def test_cleanup_rejects_symlink(self):
        ci.credential_dir().symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(RuntimeError):
            ci.cleanup()
        self.assertTrue(self.root.exists())

    def test_missing_credentials_fail_before_directory_creation(self):
        with self.assertRaises(RuntimeError):
            ci.credentials()
        self.assertFalse(ci.credential_dir().exists())

    def test_source_rejects_pr_and_nonstable_tag(self):
        for event, ref in (
            ("pull_request", "refs/tags/v0.1.0"),
            ("push", "refs/tags/v0.1.0-rc1"),
        ):
            with (
                patch.dict(os.environ, {"GITHUB_EVENT_NAME": event, "GITHUB_REF": ref}),
                self.assertRaises(RuntimeError),
            ):
                ci.source()

    def test_source_matches_remote_tag_version_and_clean_commit(self):
        previous = Path.cwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, previous)
        Path("Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n')
        client = Path("apps/morino-client")
        client.mkdir(parents=True)
        (client / "Cargo.toml").write_text("[package]\nversion.workspace = true\n")
        env = {
            "GITHUB_EVENT_NAME": "push",
            "GITHUB_REF": "refs/tags/v0.1.0",
            "GITHUB_SHA": "abc",
            "RELEASE_BRANCH": "main",
            "GITHUB_OUTPUT": str(self.root / "output"),
        }
        # HEAD, event commit, remote tag, ref syntax, fetch, ancestry, status.
        responses = ["abc", "abc", "abc\trefs/tags/v0.1.0", "", "", "", ""]
        with (
            patch.dict(os.environ, env),
            patch.object(ci, "run", side_effect=responses),
        ):
            ci.source()
        self.assertIn("commit=abc\nversion=0.1.0", Path("output").read_text())
        for responses in (
            ["abc", "abc", "other\trefs/tags/v0.1.0"],
            ["abc", "abc", "abc\trefs/tags/v0.1.0", "", "", "", " M Cargo.toml"],
        ):
            with (
                patch.dict(os.environ, env),
                patch.object(ci, "run", side_effect=responses),
                self.assertRaises(RuntimeError),
            ):
                ci.source()
        with (
            patch.dict(os.environ, {**env, "GITHUB_REF": "refs/tags/v0.2.0"}),
            self.assertRaises(RuntimeError),
        ):
            ci.source()

    def test_candidate_requires_matching_hash_and_accepted_evidence(self):
        previous = Path.cwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, previous)
        path = Path("release-candidate")
        path.mkdir()
        dmg = "Morino-0.1.0-macos-arm64.dmg"
        (path / dmg).write_bytes(b"fixture")
        digest = hashlib.sha256(b"fixture").hexdigest()
        archive = "Morino-0.1.0-macos-aarch64.tar.gz"
        (path / archive).write_bytes(b"app archive")
        tar_digest = hashlib.sha256(b"app archive").hexdigest()
        provenance = {
            "source_commit": "abc",
            "source_dirty": False,
            "target": "darwin-arm64",
            "mode": "formal-release",
            "artifacts": {dmg: digest, archive: tar_digest},
            "team_id": "TEAM",
            "bundle_id": "example.app",
        }
        (path / "build-provenance.json").write_text(json.dumps(provenance))
        (path / "SHA256SUMS").write_text(f"{digest}  {dmg}\n{tar_digest}  {archive}\n")
        (path / "Morino.app-SHA256SUMS").write_text("fixture")
        (path / "notary-submit.json").write_text('{"status":"Accepted","id":"id"}')
        (path / "notary-log.json").write_text("{}")
        (path / "notary-app-submit.json").write_text('{"status":"Accepted","id":"app"}')
        (path / "notary-app-log.json").write_text("{}")
        with patch.dict(
            os.environ, {"RELEASE_VERSION": "0.1.0", "RELEASE_COMMIT": "abc"}
        ):
            ci.candidate()
            self.assertTrue(Path("release-notes.md").exists())
            restated = path / "build-provenance.json"
            restated.write_text(
                json.dumps({k: v for k, v in provenance.items() if k != "target"})
            )
            with self.assertRaises(RuntimeError):
                ci.candidate()
            restated.write_text(json.dumps(provenance))
            legacy_dmg = path / "Morino-0.1.0-macos-arm64-appkit.dmg"
            (path / dmg).rename(legacy_dmg)
            with self.assertRaises(FileNotFoundError):
                ci.candidate()
            legacy_dmg.rename(path / dmg)
            (path / "notary-submit.json").write_text('{"status":"Invalid","id":"id"}')
            with self.assertRaises(RuntimeError):
                ci.candidate()
            (path / "notary-submit.json").write_text('{"status":"Accepted","id":"id"}')
            (path / archive).write_bytes(b"corrupt")
            with self.assertRaises(RuntimeError):
                ci.candidate()

    def test_workflows_have_no_duplicate_secret_keys_or_redundant_fallbacks(self):
        workflows = Path(__file__).parent
        for workflow in sorted(workflows.glob("*.yml")):
            text = workflow.read_text(encoding="utf-8")
            in_secrets = False
            secret_keys = []
            for line in text.splitlines():
                if line == "    secrets:":
                    in_secrets = True
                    continue
                if in_secrets:
                    if line and not line.startswith("      "):
                        break
                    match = re.match(r"^      ([A-Z0-9_]+):$", line)
                    if match:
                        secret_keys.append(match.group(1))
            if secret_keys:
                self.assertEqual(
                    len(secret_keys),
                    len(set(secret_keys)),
                    f"{workflow.name}: {secret_keys}",
                )
            redundant = re.findall(r"(secrets\.[A-Z0-9_]+)\s*\|\|\s*\1\b", text)
            self.assertEqual(redundant, [], f"{workflow.name}: {redundant}")
        release = (workflows / "release.yml").read_text(encoding="utf-8")
        self.assertIn(
            "secrets.MORINO_SELF_SIGNED_P12_BASE64 || secrets.OCTARIUM_SELF_SIGNED_P12_BASE64",
            release,
        )
        self.assertIn(
            "secrets.MORINO_SELF_SIGNED_PASSWORD || secrets.OCTARIUM_SELF_SIGNED_PASSWORD",
            release,
        )
        self.assertIn(
            "secrets.MORINO_NIGHTLY_MANIFEST_KEY || secrets.OCTARIUM_NIGHTLY_MANIFEST_KEY",
            release,
        )

    def test_release_workflow_groups_by_target_os_with_phased_builds(self):
        release = (Path(__file__).parent / "release.yml").read_text(encoding="utf-8")
        jobs = {}
        current = None
        in_jobs = False
        for line in release.splitlines():
            if line == "jobs:":
                in_jobs = True
                continue
            if not in_jobs:
                continue
            if re.match(r"^[a-z]", line):
                break
            match = re.match(r"^  ([a-z0-9_-]+):$", line)
            if match:
                current = match.group(1)
                jobs[current] = []
            elif current is not None:
                jobs[current].append(line)

        self.assertEqual(
            set(jobs), {"validate", "macos", "linux", "android", "ios", "publish"}
        )
        publish_text = "\n".join(jobs["publish"])
        self.assertIn("needs: [validate, macos, linux, android, ios]", publish_text)

        env_jobs = {
            name
            for name, lines in jobs.items()
            if any(line == "    environment: macos-nightly-release" for line in lines)
        }
        self.assertEqual(env_jobs, {"macos", "publish"})

        macos_text = "\n".join(jobs["macos"])
        prebuilt_pos = macos_text.index("packaging/distribute.py --build-prebuilt")
        daemon_pos = macos_text.index("packaging/package_daemon.py")
        formal_cred_pos = macos_text.index("macos_release.py credentials")
        nightly_cred_pos = macos_text.index("macos_release.py self-signed-credentials")
        self.assertLess(prebuilt_pos, daemon_pos)
        self.assertLess(daemon_pos, formal_cred_pos)
        self.assertLess(daemon_pos, nightly_cred_pos)
        self.assertIn("--prebuilt-dir target/prebuilt/darwin-arm64", macos_text)

        linux_text = "\n".join(jobs["linux"])
        self.assertIn("packaging/distribute.py --build-prebuilt target/prebuilt/linux-x64", linux_text)
        self.assertIn("--prebuilt-dir \"target/prebuilt/${{ matrix.prebuilt_target }}\"", linux_text)
        phase3_step = linux_text.split("Phase 3: Assemble standalone daemon archive", 1)[1].split(
            "Phase 3: Smoke test unpacked host archive", 1
        )[0]
        self.assertIn(
            "MORINO_OTA_PUBLIC_KEYS: ${{ vars.MORINO_INTERNAL_OTA_PUBLIC_KEYS }}",
            phase3_step,
        )
        self.assertIn(
            "MORINO_OTA_NIGHTLY_IDENTITY: ${{ needs.validate.outputs.channel == 'nightly' && needs.validate.outputs.identity || '' }}",
            phase3_step,
        )

        for workflow_path in sorted(Path(__file__).parent.glob("*.yml")):
            text = workflow_path.read_text(encoding="utf-8")
            for match in re.finditer(r"actions/setup-java@([0-9a-f]+)", text):
                self.assertEqual(
                    match.group(1),
                    "d1374f8ac74474200d16ef8ecee22c7ae7a51880",
                    f"{workflow_path.name} must pin setup-java v6.3.0 (Node 24)",
                )

        for artifact_name in (
            "daemon-host-macos-arm64",
            "daemon-host-${{ matrix.daemon_target }}",
            "Morino-formal-macos-arm64-${{ needs.validate.outputs.commit }}",
            "Morino-internal-linux-x64",
            "Morino-mobile-android-arm64",
            "Morino-mobile-ios-arm64",
        ):
            self.assertIn(f"name: {artifact_name}", release)

        validate_text = "\n".join(jobs["validate"])
        self.assertIn("remote_sign_macos:", validate_text)
        self.assertIn("remote_sign_ios:", validate_text)
        self.assertIn("format('{0}', vars.MORINO_REMOTE_SIGN_IOS) != '0'", validate_text)
        self.assertNotIn("vars.MORINO_REMOTE_SIGN_IOS != '0'", validate_text)
        self.assertIn("desktop_bundle_id:", validate_text)
        self.assertIn("ios_bundle_id:", validate_text)
        self.assertIn("android_bundle_id:", validate_text)
        self.assertIn("packaging/distribute.py --assemble-unsigned", macos_text)
        self.assertIn(".github/workflows/remote_sign.py macos", macos_text)
        self.assertIn("needs.validate.outputs.remote_sign_macos == 'true'", macos_text)
        self.assertIn(
            "needs.validate.outputs.manual_nightly != 'true' && needs.validate.outputs.remote_sign_macos != 'true'",
            macos_text,
        )
        ios_text = "\n".join(jobs["ios"])
        self.assertIn(".github/workflows/remote_sign.py ios", ios_text)
        self.assertIn("needs.validate.outputs.remote_sign_ios == 'true'", ios_text)
        self.assertIn("MORINO_IOS_BUNDLE_ID", ios_text)

    def test_dist_cache_scopes_are_wired_across_warmup_release_and_artifacts(self):
        def parse_jobs(workflow_path: Path) -> dict[str, str]:
            text = workflow_path.read_text(encoding="utf-8")
            jobs: dict[str, list[str]] = {}
            current = None
            in_jobs = False
            for line in text.splitlines():
                if line == "jobs:":
                    in_jobs = True
                    continue
                if not in_jobs:
                    continue
                if re.match(r"^[a-z]", line):
                    break
                match = re.match(r"^  ([a-z0-9_-]+):$", line)
                if match:
                    current = match.group(1)
                    jobs[current] = []
                elif current is not None:
                    jobs[current].append(line)
            return {name: "\n".join(lines) for name, lines in jobs.items()}

        def extract_cache_uses(job_text: str) -> list[tuple[str, str]]:
            return re.findall(
                r"uses:\s*\./\.github/actions/rust-dist-cache\s*\n"
                r"\s*with:\s*\n"
                r"\s*scope:\s*([^\n]+)\n"
                r"\s*save:\s*'([^']+)'",
                job_text,
            )

        workflows = Path(__file__).parent
        warmup_path = workflows / "cache-warmup.yml"
        warmup_text = warmup_path.read_text(encoding="utf-8")
        warmup_jobs = parse_jobs(warmup_path)
        expected_warmup = {
            "macos-arm64": "dist-macos-arm64-nsh",
            "linux-x64": "dist-linux-x64",
            "linux-arm64-daemon": "dist-linux-arm64-daemon",
            "android-arm64": "dist-android-arm64-nsh",
            "ios-arm64": "dist-ios-arm64-nsh",
        }
        self.assertEqual(set(warmup_jobs), set(expected_warmup) | {"cleanup", "check-publish"})
        self.assertIn("cancel-in-progress: false", warmup_text)
        self.assertIn("actions: write", warmup_jobs["cleanup"])
        self.assertEqual(warmup_text.count("actions: write"), 1)
        self.assertIn("github.ref == 'refs/heads/main'", warmup_jobs["cleanup"])
        self.assertIn("toJSON(needs)", warmup_jobs["cleanup"])
        for target in expected_warmup:
            self.assertIn(f"          - {target}", warmup_text)
        for job_name, scope in expected_warmup.items():
            self.assertEqual(extract_cache_uses(warmup_jobs[job_name]), [(scope, "true")])

        self.assertIn("'.github/actions/setup-nsh/**'", warmup_text)
        self.assertIn("'ui/kit/fonts.json'", warmup_text)
        android_warmup = warmup_jobs["android-arm64"]
        self.assertIn("runs-on: ubuntu-24.04", android_warmup)
        self.assertIn("ndk;29.0.14206865", android_warmup)
        for env_line in (
            "CARGO_TARGET_DIR: ${{ github.workspace }}/target",
            "CARGO_PROFILE_RUNNER_LTO: thin",
            "CARGO_PROFILE_RUNNER_CODEGEN_UNITS: '4'",
        ):
            self.assertIn(env_line, android_warmup)
        self.assertIn(
            "packaging/warm_nsh.py android",
            android_warmup,
        )

        ios_warmup = warmup_jobs["ios-arm64"]
        self.assertIn("runs-on: macos-26", ios_warmup)
        self.assertNotIn("MACOSX_DEPLOYMENT_TARGET", ios_warmup)
        for env_line in (
            "CARGO_TARGET_DIR: ${{ github.workspace }}/target",
            "CARGO_PROFILE_RUNNER_LTO: thin",
            "CARGO_PROFILE_RUNNER_CODEGEN_UNITS: '4'",
        ):
            self.assertIn(env_line, ios_warmup)
        self.assertIn("packaging/warm_nsh.py ios", ios_warmup)

        for nsh_job in ("macos-arm64", "android-arm64", "ios-arm64"):
            job = warmup_jobs[nsh_job]
            self.assertIn("needs.check-publish.outputs.active != 'true'", job)
            self.assertIn("inputs.benchmark && '--benchmark'", job)
            self.assertIn("inputs.benchmark != true && steps.cache.outputs.r2-hit", job)
            self.assertIn("nsh_cache.py prune", job)
            self.assertIn("r2.sh save", warmup_jobs[nsh_job])
            self.assertIn("steps.cache.outputs.r2-hit != 'true'", warmup_jobs[nsh_job])

        cache_action = (
            workflows.parent / "actions" / "rust-dist-cache" / "action.yml"
        ).read_text(encoding="utf-8")
        self.assertIn("nsh_cache.py\" resolve", cache_action)
        self.assertIn("r2.sh\" restore", cache_action)
        self.assertIn("uses: actions/cache/restore@", cache_action)
        self.assertIn("Swatinem/rust-cache@", cache_action)

        setup_nsh = (
            workflows.parent / "actions" / "setup-nsh" / "action.yml"
        ).read_text(encoding="utf-8")
        self.assertIn("Reusing cached", setup_nsh)
        self.assertIn("$HOME/.nsh/bin/nsh", setup_nsh)

        release_jobs = parse_jobs(workflows / "release.yml")
        expected_release = {
            "macos": "dist-macos-arm64-nsh",
            "linux": "${{ matrix.cache_scope }}",
            "android": "dist-android-arm64-nsh",
            "ios": "dist-ios-arm64-nsh",
        }
        for job_name, scope in expected_release.items():
            self.assertEqual(
                extract_cache_uses(release_jobs[job_name]), [(scope, "false")]
            )
        self.assertNotIn("MACOSX_DEPLOYMENT_TARGET", release_jobs["ios"])

        artifact_jobs = parse_jobs(workflows / "app-artifacts.yml")
        expected_artifacts = {
            "linux-x64": "dist-linux-x64",
            "macos-arm64": "dist-macos-arm64-nsh",
            "android-arm64": "dist-android-arm64-nsh",
            "ios-arm64": "dist-ios-arm64-nsh",
        }
        for job_name, scope in expected_artifacts.items():
            self.assertEqual(
                extract_cache_uses(artifact_jobs[job_name]), [(scope, "false")]
            )
        self.assertNotIn("MACOSX_DEPLOYMENT_TARGET", artifact_jobs["ios-arm64"])


if __name__ == "__main__":
    unittest.main()
