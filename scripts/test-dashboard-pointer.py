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
    for tree in ("src", "crates", "vendor", "design", "protocol", "tests/fixtures"):
        shutil.copytree(ROOT / tree, dest / tree, ignore=shutil.ignore_patterns("target", ".git", "node_modules", "dashboard"))
    dashboard = dest / "crates/audiorouter-dashboard"
    with (dashboard / "Cargo.toml").open("a") as f:
        f.write('\n[dev-dependencies.gpui]\nversion = "=0.2.2"\nfeatures = ["test-support"]\n')
    src = dashboard / "src"
    # Mark the actual Bezier midpoint in the test build, without a hit handler.
    patchbay = src / "view/patchbay.rs"
    code = patchbay.read_text()
    marker = "            let reason = &self.data()[\"route_reasons\"][i][\"code\"];"
    assert code.count(marker) == 1
    patchbay.write_text(code.replace(marker, """
            chips.push(div().absolute().left(px(mid.x)).top(px(mid.y))
                .debug_selector(|| format!("wire:{segment}")));
""" + marker))
    shutil.copy(ROOT / "scripts/dashboard_pointer.rs", src / "view/pointer_qa.rs")
    # GPUI test windows have no NSWindow. Inspect the menu before AppKit presentation.
    view = src / "view.rs"
    code = view.read_text()
    show = "Self::draft_menu(window, menu);"
    assert code.count(show) == 1
    view.write_text(code.replace(show, "self.internal.as_mut().unwrap().menu = Some(menu);"))
    with view.open("a") as f:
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
