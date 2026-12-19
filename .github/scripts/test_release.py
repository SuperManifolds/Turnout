"""Offline checks for release safeguards. Run on Unix with minisign on PATH."""
import base64
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from release_manifest import PLATFORM_ASSETS, asset_url
from verify_release import check_entry

SCRIPTS = Path(__file__).resolve().parent
FIXTURES = SCRIPTS.parents[1] / "crates/turnout-updater/tests/fixtures"
BASE = "https://github.com/SuperManifolds/Turnout/releases/download/v1.2.3"


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_manifest_asset_base_url(self):
        key = "linux-x86_64-deb"
        asset = PLATFORM_ASSETS[key]
        shutil.copyfile(FIXTURES / "Turnout.deb", self.root / asset)
        shutil.copyfile(FIXTURES / "Turnout.deb.sig.b64", self.root / f"{asset}.sig")
        manifest = self.root / "latest.json"
        pub = (FIXTURES / "test.pub.b64").read_text().strip()
        args = ["--version", "1.2.3", "--dist", self.root, "--only", key]
        tag = ["--tag", "v1.2.3"]
        base = "https://updates.sorlie.io/turnout/v1.2.3/"
        override = ["--base-url", base]
        for options, prefix in [(tag, BASE + "/"), (override, base), (tag + override, base)]:
            with self.subTest(options=options):
                subprocess.run([sys.executable, SCRIPTS / "make_latest_json.py", *args, *options,
                                "-o", manifest], check=True)
                entry = json.loads(manifest.read_text())["platforms"][key]
                self.assertEqual(entry["url"], prefix + asset)
                subprocess.run([sys.executable, SCRIPTS / "verify_release.py", manifest, *args,
                                *options, "--pubkey", pub], check=True)

    def test_signed_payload_must_match_target_cpu(self):
        pub = base64.b64decode((FIXTURES / "test.pub.b64").read_bytes()).decode().splitlines()[-1]
        for key, name in PLATFORM_ASSETS.items():
            if not name.endswith((".app.tar.gz", ".AppImage")):
                continue
            for arch, prefix in [("x86_64", "Turnout"), ("aarch64", "Turnout_arm64")]:
                with self.subTest(key=key, arch=arch):
                    fixture = prefix + (".AppImage" if name.endswith(".AppImage") else ".app.tar.gz")
                    shutil.copyfile(FIXTURES / fixture, self.root / name)
                    entry = {"url": asset_url(BASE, name),
                             "signature": (FIXTURES / (fixture + ".sig.b64")).read_text()}
                    errors = check_entry(key, entry, "1.2.3", BASE, self.root, pub)
                    if arch in key:
                        self.assertEqual(errors, [])
                    else:
                        self.assertIn("architecture", " ".join(errors))

    def test_bridges_install_only_inside_a_fresh_home(self):
        # Intercept the first install command before it can unpack or run anything.
        for platform, command in [("macos", "tar"), ("appimage", "install")]:
            with self.subTest(platform=platform):
                home = self.root / platform
                home.mkdir()
                sentinel = home / "Applications/Turnout.app"
                sentinel.mkdir(parents=True)
                stub = self.root / command
                stub.write_text('#!/bin/bash\nprintf "%s\\n" "$HOME" "$XDG_DATA_HOME" "$@"\nexit 78\n')
                stub.chmod(0o755)
                env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", HOME=str(home),
                           XDG_DATA_HOME=str(home / "data"), TMPDIR=str(self.root))
                result = subprocess.run(["bash", SCRIPTS / f"bridge_{platform}.sh", "old", "probe",
                                         "fixture", "1.2.3", "1.2.4"], env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 78, result.stderr)
                scratch, data, *args = result.stdout.splitlines()
                self.assertNotEqual(Path(scratch), home)
                self.assertTrue(Path(data).is_relative_to(scratch))
                self.assertTrue(Path(args[-1]).is_relative_to(scratch))
                self.assertTrue(sentinel.exists())

    def test_system_bridge_requires_disposable_container(self):
        result = subprocess.run(["bash", SCRIPTS / "bridge_pkg.sh", "unsupported", "old", "new",
                                 "probe", "fixture", "1.2.3"], capture_output=True, text=True, env={"PATH": os.environ["PATH"], "HOME": str(self.root)})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("disposable", result.stdout + result.stderr)

    def test_linuxdeploy_digest_checked_before_execution(self):
        binary = self.root / "target/release/turnout-tauri"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"__TAURI_BUNDLE_TYPE_VAR_UNK")
        binary.chmod(0o755)
        crate = self.root / "crates/turnout-app"
        (crate / "icons").mkdir(parents=True)
        (crate / "icons/icon.png").touch()
        (crate / "Cargo.toml").write_text('version = "1.2.3"\n')
        (self.root / ".github").mkdir()
        (self.root / ".github/scripts").symlink_to(SCRIPTS)
        for command, body in [("cargo", "exit 0"), ("curl", """
while [ "$1" != -o ]; do shift; done
printf '#!/bin/bash\\ntouch executed\\nexit 1\\n' > "$2"
""")]:
            stub = self.root / command
            stub.write_text("#!/bin/bash\n" + body)
            stub.chmod(0o755)
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}")
        for arch in ["x86_64", "aarch64"]:
            with self.subTest(arch=arch):
                result = subprocess.run(["bash", SCRIPTS / "package_linux.sh", arch, "dist"],
                                        cwd=self.root, env=env, text=True, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((self.root / "executed").exists())
                self.assertIn("digest", result.stdout + result.stderr)

    def test_packaging_refuses_signing_credentials(self):
        for key in ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"]:
            env = dict(os.environ, **{key: "forbidden"})
            result = subprocess.run(["bash", SCRIPTS / "package_linux.sh", "x86_64", "dist"],
                                    cwd=self.root, env=env, text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("signing credentials", result.stderr)

    def test_only_signer_inherits_credentials(self):
        artifact = "Turnout.deb"
        shutil.copyfile(FIXTURES / artifact, self.root / artifact)
        signer = self.root / "tauri"
        signer.write_text("""#!/bin/bash
set -eu
: "${TAURI_SIGNING_PRIVATE_KEY:?}" "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:?}"
cp "$FIXTURE_SIG" "$5.sig"
""")
        verifier = self.root / "minisign"
        verifier.write_text("""#!/bin/bash
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" ]; then
    echo 'verifier inherited credentials' >&2
    exit 1
fi
exec "$REAL_MINISIGN" "$@"
""")
        for stub in [signer, verifier]:
            stub.chmod(0o755)
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", TAURI=str(signer),
                   TAURI_SIGNING_PRIVATE_KEY="signer-only", TAURI_SIGNING_PRIVATE_KEY_PASSWORD="signer-only",
                   FIXTURE_SIG=str(FIXTURES / (artifact + ".sig.b64")), REAL_MINISIGN=shutil.which("minisign"),
                   UPDATER_PUBKEY=(FIXTURES / "test.pub.b64").read_text())
        subprocess.run(["bash", SCRIPTS / "sign_artifacts.sh", self.root, "1.2.3"], env=env, check=True)


if __name__ == "__main__":
    unittest.main()
