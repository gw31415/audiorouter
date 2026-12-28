"""Isolated DeviceProvider conformance test. No app launch or HAL installation."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
IDENTITY = os.environ["CODE_SIGN_IDENTITY"]


def run(*args, **kwargs):
    subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def sign(path, identifier):
    run("/usr/bin/codesign", "-f", "--sign", IDENTITY, "--timestamp=none",
        "--options", "runtime", "--identifier", identifier, path)


def bundle(path, identifier, kind, **metadata):
    contents = path / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    run("xcrun", "clang", "-x", "c", "-", "-o", contents / "MacOS/Fixture",
        input=b"int main(void) { return 1; }")
    (contents / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleIdentifier=identifier, CFBundleExecutable="Fixture",
        CFBundlePackageType=kind, CFBundleVersion="1", **metadata)))
    sign(path, identifier)


with tempfile.TemporaryDirectory() as stage:
    root = Path(stage).resolve()
    manifest = json.loads((ROOT / "protocol/tests/device-provider.json").read_text())
    app = root / "Sound.app"
    driver = root / "Sound.driver"
    helper = app / "Contents/Helpers/AudioRouterDeviceProvider"
    helper.parent.mkdir(parents=True)
    run("xcrun", "clang", "-fobjc-arc", "-framework", "Foundation",
        ROOT / "protocol/tests/signed-helper.m", "-o", helper)
    sign(helper, manifest["id"] + ".AudioRouterDeviceProvider")
    manifest["helperSHA256"] = hashlib.sha256(helper.read_bytes()).hexdigest()
    data = json.dumps(manifest).encode()
    resources = app / "Contents/Resources"
    resources.mkdir()
    (resources / "AudioRouterDeviceProvider.json").write_bytes(data)
    bundle(app, manifest["id"], "APPL",
           AudioRouterDeviceProviderSHA256=hashlib.sha256(data).hexdigest())
    bundle(driver, manifest["driver"], "BNDL", AudioRouterDeviceProviderID=manifest["id"])
    run("cargo", "test", "--profile", os.environ.get("AR_TEST_PROFILE", "test"), "-p", "audiorouter", "--bin", "audiorouter",
        "daemon::providers::tests::signed_helper_round_trip", "--", "--ignored",
        env={**os.environ, "DEVICE_PROVIDER_FIXTURE": str(root), "AUDIOROUTER_HOME": str(root)})
