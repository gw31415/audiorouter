#!/usr/bin/env python3
"""Run the draft canvas through GPUI with no hardware or control socket."""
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
        shutil.copytree(ROOT / tree, dest / tree,
                        ignore=shutil.ignore_patterns("target", ".git", "node_modules"))
    dashboard = dest / "crates/audiorouter-dashboard"
    with (dashboard / "Cargo.toml").open("a") as f:
        f.write('\n[dev-dependencies.gpui]\nversion = "=0.2.2"\nfeatures = ["test-support"]\n')
    src = dashboard / "src"
    shutil.copy(ROOT / "scripts/composite_pointer.rs", src / "view/composite_pointer.rs")
    with (src / "view.rs").open("a") as f:
        f.write("\n#[cfg(test)] mod composite_pointer;\n")
    with (src / "view/internal.rs").open("a") as f:
        f.write("""
#[cfg(test)]
impl Dashboard {
    pub(super) fn setup_test_graph(&mut self, d: Definition, w: &mut Window, cx: &mut Context<Self>) {
        self.internal = Some(Session {
            live: None, edit: Editor::new(d), layout: Default::default(), zoom: 0.,
            layouts: Default::default(), catalog: Value::Null, menu: None,
            message: String::new(), confirm: false,
        });
        w.activate_window();
        self.keyboard.focus(w);
        cx.notify();
    }
}
""")
    canvas = src / "view/patchbay/internal.rs"
    code = canvas.read_text()
    for key in ("draft-card:{name}", "draft-port:{source}:{name}"):
        marker = f'.id(SharedString::from(format!("{key}")))'
        assert code.count(marker) == 1, marker
        code = code.replace(marker, f'.debug_selector(|| format!("{key}"))' + marker)
    canvas.write_text(code)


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
