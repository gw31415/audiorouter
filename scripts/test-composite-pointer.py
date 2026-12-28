#!/usr/bin/env python3
"""Run the draft canvas through GPUI with no hardware or control socket."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent.parent


def stage(dest):
    for file in ("Cargo.toml", "Cargo.lock", "build.rs"):
        shutil.copy(ROOT / file, dest)
    for tree in ("src", "crates", "vendor", "design", "protocol", "tests/fixtures"):
        shutil.copytree(ROOT / tree, dest / tree,
                        ignore=shutil.ignore_patterns("target", ".git", "node_modules"))
    dashboard = dest / "crates/audiorouter-dashboard"
    with (dashboard / "Cargo.toml").open("a") as f:
        f.write('\n[dev-dependencies.gpui]\nversion = "=0.2.2"\nfeatures = ["test-support"]\n')
    src = dashboard / "src"
    shutil.copy(ROOT / "scripts/composite_pointer.rs", src / "view/composite_pointer.rs")
    with (src / "view.rs").open("a") as f:
        f.write("\n#[cfg(test)] mod composite_pointer;\n")
    canvas = src / "view/patchbay/internal.rs"
    code = canvas.read_text()
    for key in ("draft-card:{name}", "draft-port:{source}:{name}"):
        marker = f'.id(SharedString::from(format!("{key}")))'
        assert code.count(marker) == 1, marker
        code = code.replace(marker, f'.debug_selector(|| format!("{key}"))' + marker)
    canvas.write_text(code)
    buttons = src / "view/internal.rs"
    code = buttons.read_text()
    marker = ".child(title.to_owned())"
    assert code.count(marker) == 1
    buttons.write_text(code.replace(marker, ".debug_selector(|| title.to_owned())" + marker))


def main():
    with tempfile.TemporaryDirectory(prefix="composite-pointer-") as tmp:
        dest = Path(tmp)
        stage(dest)
        env = dict(os.environ, AUDIOROUTER_HOME=str(dest / "home"),
                   CARGO_PROFILE_TEST_DEBUG="0", CARGO_INCREMENTAL="0")
        subprocess.run([os.environ.get("CARGO", "cargo"), "test", "-p", "audiorouter-dashboard",
                        "--bin", "audiorouter-dashboard", "composite_pointer::", "--",
                        "--test-threads=1"], cwd=dest, env=env, check=True)


if __name__ == "__main__":
    main()
