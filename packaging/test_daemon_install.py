import hashlib
import io
import json
import os
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "packaging" / "daemon" / "install.sh"
TEMPLATES = ROOT / "packaging" / "daemon"

VERSION = "0.1.0"
NIGHTLY_TAG = "nightly-202612152351-58c9572deba6"
NIGHTLY_IDENTITY = "0.1.0-nightly.202612152351"
STABLE_TAG = "v0.1.0"
STABLE_IDENTITY = "0.1.0"
TARGETS = {
    "linux-amd64": "x86_64-unknown-linux-gnu",
    "linux-arm64": "aarch64-unknown-linux-gnu",
    "macos-arm64": "aarch64-apple-darwin",
}


def fixture_archive(identity, target):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work) / f"morino-daemon-{VERSION}-{target}"
        (root / "bin").mkdir(parents=True)
        (root / "config").mkdir()
        binary = root / "bin" / "morino-daemon"
        binary.write_text(
            "#!/bin/sh\n"
            f"# fixture {identity} {target}\n"
            'case "${1:-}" in\n'
            "  --help) exit 0 ;;\n"
            '  health) [ -z "${FAKE_DAEMON_UNHEALTHY:-}" ] || exit 1; exit 0 ;;\n'
            "  *) exit 0 ;;\n"
            "esac\n"
        )
        binary.chmod(0o755)
        supervisor = root / "bin" / "morino-supervisor"
        supervisor.write_text(
            "#!/bin/sh\n"
            f"# fixture supervisor {identity} {target}\n"
            'case "${1:-}" in\n'
            "  --help) exit 0 ;;\n"
            "  reload)\n"
            '    if [ -n "${FAKE_SERVICE_LOG:-}" ]; then\n'
            '      printf "morino-supervisor %s\\n" "$*" >> "$FAKE_SERVICE_LOG"\n'
            "    fi\n"
            "    exit 0 ;;\n"
            "  *) exit 0 ;;\n"
            "esac\n"
        )
        supervisor.chmod(0o755)
        configs = (
            ("morino-daemon.service", "daemon.env.example")
            if target.startswith("linux-")
            else ("app.morino.daemon.plist",)
        )
        for name in configs:
            shutil.copy2(TEMPLATES / name, root / "config" / name)
        build = {
            "version": identity,
            "target": TARGETS[target],
            "commit": "58c9572deba62fd5972363f8edc05f0ee7ba19c6",
            "lock_sha256": "0" * 64,
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "supervisor_sha256": hashlib.sha256(supervisor.read_bytes()).hexdigest(),
            "public_keys": ["fixturePublicKeyBase64=="],
            "rustc": "rustc fixture",
        }
        (root / "build.json").write_text(json.dumps(build, indent=2) + "\n")
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w:gz") as output:
            output.add(root, arcname=root.name)
        return archive.getvalue()


class ReleaseFixture:
    def __init__(self):
        self.assets = {}
        self.sums = {}
        self.releases = {}
        self.order = [NIGHTLY_TAG, STABLE_TAG]
        self.tamper = False
        self.names = {}
        for tag, identity in ((NIGHTLY_TAG, NIGHTLY_IDENTITY), (STABLE_TAG, STABLE_IDENTITY)):
            sums = []
            assets = []
            for target in TARGETS:
                name = f"morino-daemon-{identity}-{target}.tar.gz"
                data = fixture_archive(identity, target)
                digest = hashlib.sha256(data).hexdigest()
                self.assets[(tag, name)] = data
                self.names[(tag, target)] = name
                sums.append(f"{digest}  {name}")
                assets.append({"name": name})
            self.sums[tag] = "\n".join(sums) + "\n"
            self.releases[tag] = {
                "tag_name": tag,
                "name": f"Morino {identity}",
                "draft": False,
                "prerelease": tag.startswith("nightly-"),
                "assets": assets,
            }

    def digest(self, tag, target):
        name = self.names[(tag, target)]
        return hashlib.sha256(self.assets[(tag, name)]).hexdigest()


class FixtureHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        fixture = self.server.fixture
        path = urlparse(self.path).path
        prefix = "/repos/TexasOct/Morino"
        if path == f"{prefix}/releases":
            body = json.dumps([fixture.releases[tag] for tag in fixture.order], indent=2).encode()
            return self.send_body(200, "application/json", body)
        tag_prefix = f"{prefix}/releases/tags/"
        if path.startswith(tag_prefix):
            tag = path[len(tag_prefix):]
            if tag in fixture.releases:
                body = json.dumps(fixture.releases[tag], indent=2).encode()
                return self.send_body(200, "application/json", body)
            return self.send_body(404, "application/json", b'{"message": "Not Found"}')
        download_prefix = "/releases/download/"
        if path.startswith(download_prefix):
            tag, _, name = path[len(download_prefix):].partition("/")
            if name == "SHA256SUMS" and tag in fixture.sums:
                return self.send_body(200, "text/plain", fixture.sums[tag].encode())
            data = fixture.assets.get((tag, name))
            if data is not None:
                if fixture.tamper:
                    data = data[:-1] + bytes([data[-1] ^ 0xFF])
                return self.send_body(200, "application/gzip", data)
            return self.send_body(404, "text/plain", b"not found")
        return self.send_body(404, "text/plain", b"not found")

    def send_body(self, status, content_type, body):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


@unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "installer intentionally refuses root")
class DaemonInstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixture = ReleaseFixture()
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), FixtureHandler)
        cls.server.fixture = cls.fixture
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        cls.base_url = f"http://127.0.0.1:{cls.server.server_address[1]}"

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self):
        self.fixture.tamper = False
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.tmp = Path(temporary.name)
        self.home = self.tmp / "home"
        self.home.mkdir()
        self.fake_bin = self.tmp / "fakebin"
        self.fake_bin.mkdir()
        self.service_log = self.tmp / "service.log"
        self.platform("linux-amd64")

    def write_exec(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def platform(self, name):
        if name == "linux-amd64":
            system, machine = "Linux", "x86_64"
        elif name == "linux-arm64":
            system, machine = "Linux", "aarch64"
        elif name == "darwin-arm64":
            system, machine = "Darwin", "arm64"
        elif name == "darwin-x86_64":
            system, machine = "Darwin", "x86_64"
        else:
            raise AssertionError(name)
        self.write_exec(
            self.fake_bin / "uname",
            "#!/bin/sh\n"
            'case "$1" in\n'
            f'-s) printf "%s\\n" "{system}" ;;\n'
            f'-m) printf "%s\\n" "{machine}" ;;\n'
            "*) exit 1 ;;\n"
            "esac\n",
        )
        for manager in ("systemctl", "launchctl", "sysctl"):
            path = self.fake_bin / manager
            if path.exists():
                path.unlink()
        if system == "Linux":
            self.write_exec(
                self.fake_bin / "systemctl",
                "#!/bin/sh\n"
                'if [ -n "${FAKE_SERVICE_LOG:-}" ]; then\n'
                '  printf "systemctl %s\\n" "$*" >> "$FAKE_SERVICE_LOG"\n'
                "fi\n"
                "exit 0\n",
            )
        else:
            self.write_exec(
                self.fake_bin / "launchctl",
                "#!/bin/sh\n"
                'if [ -n "${FAKE_SERVICE_LOG:-}" ]; then\n'
                '  printf "launchctl %s\\n" "$*" >> "$FAKE_SERVICE_LOG"\n'
                "fi\n"
                "exit 0\n",
            )
            self.write_exec(self.fake_bin / "sysctl", "#!/bin/sh\necho 0\nexit 0\n")

    def run_installer(self, *args, extra_env=None):
        environment = os.environ.copy()
        environment.update(
            {
                "HOME": str(self.home),
                "PATH": f"{self.fake_bin}:{environment['PATH']}",
                "MORINO_INSTALL_API_URL": f"{self.base_url}/repos/TexasOct/Morino",
                "MORINO_INSTALL_DOWNLOAD_BASE": f"{self.base_url}/releases/download",
                "MORINO_INSTALL_HEALTH_ATTEMPTS": "1",
                "MORINO_INSTALL_HEALTH_DELAY": "0",
                "FAKE_SERVICE_LOG": str(self.service_log),
            }
        )
        if extra_env:
            environment.update(extra_env)
        return subprocess.run(
            ["sh", str(SCRIPT), *args],
            env=environment,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def service_calls(self):
        if not self.service_log.exists():
            return []
        return self.service_log.read_text().splitlines()

    def test_channels_and_dry_run_create_nothing(self):
        result = self.run_installer("--channel", "nightly", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag: {NIGHTLY_TAG}", result.stdout)
        self.assertIn(f"asset: {self.fixture.names[(NIGHTLY_TAG, 'linux-amd64')]}", result.stdout)
        self.assertIn(f"sha256: {self.fixture.digest(NIGHTLY_TAG, 'linux-amd64')}", result.stdout)
        self.assertIn("service: systemd user service", result.stdout)
        self.assertFalse((self.home / ".local").exists())
        self.assertFalse((self.home / ".config").exists())
        self.assertFalse((self.home / ".morino-standalone").exists())

        result = self.run_installer("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag: {STABLE_TAG}", result.stdout)
        self.assertIn(f"asset: {self.fixture.names[(STABLE_TAG, 'linux-amd64')]}", result.stdout)

        result = self.run_installer("--channel", "nightly", "--version", "0.1.0", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag: {STABLE_TAG}", result.stdout)

        result = self.run_installer("--channel=nightly", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag: {NIGHTLY_TAG}", result.stdout)

    def test_version_aliases_and_invalid_values(self):
        cases = (
            ("0.1.0", STABLE_TAG, STABLE_IDENTITY),
            ("v0.1.0", STABLE_TAG, STABLE_IDENTITY),
            ("0.1.0-nightly.202612152351", NIGHTLY_TAG, NIGHTLY_IDENTITY),
            ("0.1.0-nightly.202612152351+58c9572deba6", NIGHTLY_TAG, NIGHTLY_IDENTITY),
            (NIGHTLY_TAG, NIGHTLY_TAG, NIGHTLY_IDENTITY),
        )
        for value, tag, identity in cases:
            with self.subTest(value=value):
                result = self.run_installer("--version", value, "--dry-run")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"tag: {tag}", result.stdout)
                self.assertIn(
                    f"asset: morino-daemon-{identity}-linux-amd64.tar.gz",
                    result.stdout,
                )
        result = self.run_installer("--version", "banana", "--dry-run")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("invalid --version", result.stderr)

    def test_target_detection_and_macos_x86_rejection(self):
        self.platform("linux-arm64")
        result = self.run_installer("--channel", "nightly", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("target: linux-arm64", result.stdout)
        self.assertIn(f"asset: {self.fixture.names[(NIGHTLY_TAG, 'linux-arm64')]}", result.stdout)

        self.platform("darwin-arm64")
        result = self.run_installer("--channel", "nightly", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("target: macos-arm64", result.stdout)
        self.assertIn("service: LaunchAgent", result.stdout)

        self.platform("darwin-x86_64")
        result = self.run_installer("--channel", "nightly", "--dry-run")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("macOS x86_64 is not supported", result.stderr)

        self.platform("linux-amd64")
        result = self.run_installer(
            "--channel", "nightly", "--target", "linux-arm64", "--dry-run"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("target: linux-arm64", result.stdout)

    def test_no_service_installs_and_upgrades_only_the_binary(self):
        result = self.run_installer("--channel", "nightly", "--no-service")
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        self.assertTrue(binary.is_file())
        self.assertTrue(os.access(binary, os.X_OK))
        self.assertIn(f"fixture {NIGHTLY_IDENTITY} linux-amd64", binary.read_text())
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        meta_json = json.loads(meta.read_text())
        self.assertEqual(meta_json["version"], NIGHTLY_IDENTITY)
        self.assertEqual(meta_json["public_keys"], ["fixturePublicKeyBase64=="])
        self.assertFalse((self.home / ".config").exists())
        self.assertFalse((self.home / ".morino-standalone").exists())
        self.assertIn("service not configured", result.stdout)

        result = self.run_installer("--version", "0.1.0", "--no-service")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"fixture {STABLE_IDENTITY} linux-amd64", binary.read_text())
        self.assertEqual(json.loads(meta.read_text())["version"], STABLE_IDENTITY)

    @unittest.skipUnless(shutil.which("wget"), "wget is not installed")
    def test_wget_downloader_installs_binary(self):
        result = self.run_installer(
            "--version=0.1.0",
            "--no-service",
            extra_env={"MORINO_INSTALL_DOWNLOADER": "wget"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        self.assertIn(f"fixture {STABLE_IDENTITY} linux-amd64", binary.read_text())
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        self.assertEqual(json.loads(meta.read_text())["version"], STABLE_IDENTITY)

    def test_systemd_install_preserves_existing_env(self):
        env_path = self.home / ".config/morino-daemon/daemon.env"
        env_path.parent.mkdir(parents=True)
        env_path.write_text("# custom\nMORINO_PI_PATH=/opt/pi\n")
        env_path.chmod(0o600)
        result = self.run_installer("--channel", "nightly")
        self.assertEqual(result.returncode, 0, result.stderr)

        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        self.assertIn(f"fixture {NIGHTLY_IDENTITY} linux-amd64", binary.read_text())
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        self.assertEqual(json.loads(meta.read_text())["version"], NIGHTLY_IDENTITY)
        self.assertEqual(json.loads(meta.read_text())["public_keys"], ["fixturePublicKeyBase64=="])
        unit = self.home / ".config/systemd/user/morino-daemon.service"
        self.assertEqual(unit.stat().st_mode & 0o777, 0o644)
        self.assertIn(
            "ExecStart=%h/.local/bin/morino-supervisor --state-dir %t/morino-daemon/sup --endpoint %t/morino-daemon/daemon.sock --worker %h/.local/bin/morino-daemon --autostart -- --listen %t/morino-daemon/daemon.sock",
            unit.read_text(),
        )
        self.assertEqual(env_path.read_text(), "# custom\nMORINO_PI_PATH=/opt/pi\n")
        self.assertEqual(env_path.stat().st_mode & 0o777, 0o600)
        calls = self.service_calls()
        self.assertIn("systemctl --user daemon-reload", calls)
        self.assertIn("systemctl --user enable --now morino-daemon.service", calls)
        self.assertIn("health: ok", result.stdout)

    def test_launchd_install_renders_plist_for_home_with_ampersand(self):
        self.platform("darwin-arm64")
        self.home = self.tmp / "home & fixture"
        self.home.mkdir()
        result = self.run_installer("--channel", "nightly")
        self.assertEqual(result.returncode, 0, result.stderr)

        plist = self.home / "Library/LaunchAgents/app.morino.daemon.plist"
        self.assertEqual(plist.stat().st_mode & 0o777, 0o644)
        parsed = plistlib.loads(plist.read_bytes())
        self.assertEqual(parsed["Label"], "app.morino.daemon")
        arguments = parsed["ProgramArguments"]
        self.assertEqual(arguments[0], str(self.home / ".local/bin/morino-supervisor"))
        self.assertIn(str(self.home / ".local/bin/morino-daemon"), arguments)
        self.assertNotIn("--unix-only", arguments)
        self.assertEqual(
            parsed["EnvironmentVariables"]["MORINO_HOME"],
            str(self.home / ".morino-standalone/home"),
        )
        self.assertEqual(
            parsed["EnvironmentVariables"]["MORINO_UI_DATA_DIR"],
            str(self.home / ".morino-standalone/data"),
        )
        self.assertNotIn("/Users/REPLACE_ME", plist.read_text())
        calls = self.service_calls()
        self.assertIn(f"launchctl bootstrap gui/{os.getuid()} {plist}", calls)
        self.assertIn(f"launchctl bootout gui/{os.getuid()}/app.morino.daemon", calls)

    def test_checksum_pin_and_tampered_archive_leave_existing_binary(self):
        binary = self.home / ".local/bin/morino-daemon"
        binary.parent.mkdir(parents=True)
        binary.write_text("old binary\n")
        binary.chmod(0o755)

        result = self.run_installer(
            "--channel", "nightly", "--no-service", "--checksum", "0" * 64
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match --checksum", result.stderr)
        self.assertEqual(binary.read_text(), "old binary\n")

        digest = self.fixture.digest(NIGHTLY_TAG, "linux-amd64")
        result = self.run_installer(
            "--channel", "nightly", "--no-service", "--checksum", digest.upper()
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"fixture {NIGHTLY_IDENTITY}", binary.read_text())

        binary.write_text("old binary\n")
        self.fixture.tamper = True
        result = self.run_installer("--channel", "nightly", "--no-service")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(binary.read_text(), "old binary\n")

    def test_remote_listener_rendering_and_loopback_guard(self):
        result = self.run_installer(
            "--channel", "nightly", "--listen-remote", "127.0.0.1:7878"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        unit = self.home / ".config/systemd/user/morino-daemon.service"
        exec_lines = [line for line in unit.read_text().splitlines() if line.startswith("ExecStart=")]
        self.assertEqual(
            exec_lines,
            [
                "ExecStart=%h/.local/bin/morino-supervisor --state-dir %t/morino-daemon/sup "
                "--endpoint %t/morino-daemon/daemon.sock --worker %h/.local/bin/morino-daemon "
                "--autostart -- --listen %t/morino-daemon/daemon.sock --listen-remote 127.0.0.1:7878"
            ],
        )
        env_path = self.home / ".config/morino-daemon/daemon.env"
        self.assertEqual(env_path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(env_path.read_text(), (TEMPLATES / "daemon.env.example").read_text())
        self.assertIn("remote listener: 127.0.0.1:7878", result.stdout)

        denied_home = self.tmp / "denied-home"
        denied_home.mkdir()
        self.home = denied_home
        result = self.run_installer(
            "--channel", "nightly", "--listen-remote", "0.0.0.0:7878"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unauthenticated RemoteNoAuth", result.stderr)
        self.assertFalse((denied_home / ".local").exists())

        result = self.run_installer(
            "--channel",
            "nightly",
            "--listen-remote",
            "0.0.0.0:7878",
            "--allow-insecure-remote",
            "--dry-run",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("not loopback", result.stderr)
        self.assertIn("remote_listen: 0.0.0.0:7878", result.stdout)

        result = self.run_installer(
            "--channel", "nightly", "--listen-remote", "127.0.0.1:99999", "--dry-run"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("between 1 and 65535", result.stderr)

        result = self.run_installer(
            "--channel", "nightly", "--listen-remote", "127.0.0.1:7878", "--no-service"
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--no-service", result.stderr)

        self.platform("darwin-arm64")
        launchd_home = self.tmp / "launchd-remote"
        launchd_home.mkdir()
        self.home = launchd_home
        result = self.run_installer(
            "--channel", "nightly", "--listen-remote", "tcp://[::1]:7878"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        plist = launchd_home / "Library/LaunchAgents/app.morino.daemon.plist"
        arguments = plistlib.loads(plist.read_bytes())["ProgramArguments"]
        self.assertNotIn("--unix-only", arguments)
        self.assertIn("--listen-remote", arguments)
        self.assertEqual(arguments[arguments.index("--listen-remote") + 1], "tcp://[::1]:7878")

    def test_failed_health_check_rolls_back_previous_and_fresh_installs(self):
        result = self.run_installer("--channel", "nightly")
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        unit = self.home / ".config/systemd/user/morino-daemon.service"
        env_file = self.home / ".config/morino-daemon/daemon.env"
        previous_binary = binary.read_text()
        previous_meta = meta.read_text()
        unit.write_text(unit.read_text() + "# previous unit\n")
        env_file.write_text("# previous env\n")

        result = self.run_installer(
            "--version", "0.1.0", extra_env={"FAKE_DAEMON_UNHEALTHY": "1"}
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("previous installation restored", result.stderr)
        self.assertEqual(binary.read_text(), previous_binary)
        self.assertEqual(meta.read_text(), previous_meta)
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        self.assertIn("# previous unit", unit.read_text())
        self.assertEqual(env_file.read_text(), "# previous env\n")
        self.assertGreaterEqual(
            self.service_calls().count("systemctl --user enable --now morino-daemon.service"),
            2,
        )

        fresh_home = self.tmp / "fresh-failure"
        fresh_home.mkdir()
        self.home = fresh_home
        result = self.run_installer(
            "--channel", "nightly", extra_env={"FAKE_DAEMON_UNHEALTHY": "1"}
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((fresh_home / ".local/bin/morino-daemon").exists())
        self.assertFalse((fresh_home / ".local/bin/morino-daemon.build.json").exists())
        self.assertFalse((fresh_home / ".config/systemd/user/morino-daemon.service").exists())
        self.assertFalse((fresh_home / ".config/morino-daemon/daemon.env").exists())
        self.assertIn(
            "systemctl --user disable --now morino-daemon.service",
            self.service_calls(),
        )

    def test_uninstall_keeps_data_and_purge_requires_confirmation(self):
        result = self.run_installer("--channel", "nightly")
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        unit = self.home / ".config/systemd/user/morino-daemon.service"
        env_file = self.home / ".config/morino-daemon/daemon.env"
        data_file = self.home / ".morino-standalone/data/state"
        data_file.parent.mkdir(parents=True)
        data_file.write_text("state\n")

        result = self.run_installer("--uninstall")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(binary.exists())
        self.assertFalse(meta.exists())
        self.assertFalse(unit.exists())
        self.assertTrue(data_file.exists())
        self.assertTrue(env_file.exists())
        self.assertIn(
            "systemctl --user disable --now morino-daemon.service",
            self.service_calls(),
        )

        result = self.run_installer("--purge")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("requires --yes", result.stderr)
        self.assertTrue(data_file.exists())
        self.assertTrue(env_file.exists())

        result = self.run_installer("--purge", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(data_file.exists())
        self.assertTrue(env_file.exists())

        result = self.run_installer("--purge", "--yes")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.home / ".morino-standalone").exists())
        self.assertFalse((self.home / ".config/morino-daemon").exists())

    def test_purge_refuses_symlinked_data_directory(self):
        target = self.tmp / "actual-data"
        target.mkdir()
        (target / "keep").write_text("keep\n")
        link = self.home / ".morino-standalone"
        link.symlink_to(target, target_is_directory=True)
        result = self.run_installer("--purge", "--yes")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing to purge symlinked", result.stderr)
        self.assertTrue((target / "keep").exists())
        self.assertTrue(link.is_symlink())

    def test_invalid_arguments_fail_before_writes(self):
        cases = (
            (("--bogus",), "unknown option"),
            (("--version",), "requires a value"),
            (("--channel", "beta"), "--channel must be stable or nightly"),
            (("--target", "windows",), "--target must be"),
            (("--checksum", "xyz"), "64-character"),
            (("--listen-remote", "127.0.0.1:99999"), "between 1 and 65535"),
        )
        for arguments, message in cases:
            with self.subTest(arguments=arguments):
                result = self.run_installer(*arguments)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
        self.assertFalse((self.home / ".local").exists())

    def test_hot_upgrade_reloads_supervisor_without_stopping_service(self):
        runtime_dir = self.tmp / "run"
        sup_dir = runtime_dir / "morino-daemon" / "sup"
        result = self.run_installer(
            "--channel",
            "nightly",
            extra_env={"XDG_RUNTIME_DIR": str(runtime_dir)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        sup_dir.mkdir(parents=True, exist_ok=True)
        import socket

        control_sock = sup_dir / "control.sock"
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(srv.close)
        srv.bind(str(control_sock))
        self.service_log.write_text("")

        result = self.run_installer(
            "--version",
            "0.1.0",
            extra_env={"XDG_RUNTIME_DIR": str(runtime_dir)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.service_calls()
        self.assertIn(f"morino-supervisor reload --state-dir {sup_dir}", calls)
        self.assertNotIn("systemctl --user stop morino-daemon.service", calls)
        self.assertIn("hot-reloaded via morino-supervisor", result.stdout)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        self.assertIn(f"fixture {STABLE_IDENTITY} linux-amd64", binary.read_text())
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        self.assertEqual(json.loads(meta.read_text())["version"], STABLE_IDENTITY)

    def test_hot_upgrade_rollback_restores_daemon_without_stopping_service(self):
        runtime_dir = self.tmp / "run"
        sup_dir = runtime_dir / "morino-daemon" / "sup"
        result = self.run_installer(
            "--channel",
            "nightly",
            extra_env={"XDG_RUNTIME_DIR": str(runtime_dir)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        binary = self.home / ".local/bin/morino-daemon"
        meta = self.home / ".local/bin/morino-daemon.build.json"
        previous_binary = binary.read_text()
        previous_meta = meta.read_text()
        sup_dir.mkdir(parents=True, exist_ok=True)
        import socket

        control_sock = sup_dir / "control.sock"
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(srv.close)
        srv.bind(str(control_sock))
        self.service_log.write_text("")

        result = self.run_installer(
            "--version",
            "0.1.0",
            extra_env={
                "XDG_RUNTIME_DIR": str(runtime_dir),
                "FAKE_DAEMON_UNHEALTHY": "1",
            },
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("previous installation restored", result.stderr)
        self.assertEqual(binary.read_text(), previous_binary)
        self.assertEqual(meta.read_text(), previous_meta)
        self.assertEqual(meta.stat().st_mode & 0o777, 0o644)
        calls = self.service_calls()
        self.assertEqual(
            calls.count(f"morino-supervisor reload --state-dir {sup_dir}"),
            2,
        )
        self.assertNotIn("systemctl --user stop morino-daemon.service", calls)


if __name__ == "__main__":
    unittest.main()
