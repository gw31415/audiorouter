#!/usr/bin/env python3
"""Run GPUI event-dispatch QA without shipping test-support or using hardware."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent.parent


def stage(dest):
    (dest / "scripts").mkdir(exist_ok=True)
    shutil.copy(ROOT / "scripts/build-denoise.sh", dest / "scripts")
    for file in ("Cargo.toml", "Cargo.lock", "build.rs"):
        shutil.copy(ROOT / file, dest)
    for tree in ("src", "crates", "vendor", "design"):
        shutil.copytree(ROOT / tree, dest / tree, ignore=shutil.ignore_patterns("target", ".git", "node_modules", "dashboard"))
    dashboard = dest / "crates/audiorouter-dashboard"
    with (dashboard / "Cargo.toml").open("a") as f:
        f.write('\n[dev-dependencies.gpui]\nversion = "=0.2.2"\nfeatures = ["test-support"]\n')
    src = dashboard / "src"
    shutil.copy(ROOT / "scripts/dashboard_pointer.rs", src / "pointer_qa.rs")
    with (src / "main.rs").open("a") as f:
        f.write("\n#[cfg(test)] mod pointer_qa;\n")


def main():
    with tempfile.TemporaryDirectory(prefix="audiorouter-pointer-") as tmp:
        dest = Path(tmp)
        stage(dest)
        env = dict(os.environ, AUDIOROUTER_HOME=str(dest / "home"),
                   CARGO_PROFILE_TEST_DEBUG="0", CARGO_INCREMENTAL="0")
        subprocess.run([os.environ.get("CARGO", "cargo"), "test", "-p", "audiorouter-dashboard", "--bin",
                        "audiorouter-dashboard", "pointer_qa::", "--", "--test-threads=1"],
                       cwd=dest, env=env, check=True)


if __name__ == "__main__":
    main()
