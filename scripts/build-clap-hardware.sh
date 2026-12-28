#!/bin/bash
# Build an isolated, Developer ID signed test host. No installation, daemon,
# configuration or service changes. The production binary has no path override.
set -euo pipefail
cd "$(dirname "$0")/.."
stage=$(realpath "${1:?path to the staged Koe.app}")
test "$(basename "$stage")" = Koe.app
test "$(uname -s)" = Darwin
dir=$(mktemp -d)
echo "Test workspace: $dir"
mkdir "$dir/work"
tar -cf - --exclude='*/target' --exclude='*/node_modules' --exclude='*/dist' Cargo.toml Cargo.lock LICENSE README.md src build.rs crates protocol vendor scripts assets | tar -xf - -C "$dir/work"
cd "$dir/work"
# Substitute only the parent of the signed app; all native checks still run.
python3 - "$stage" <<'PY'
import pathlib,sys
p=pathlib.Path('src/inline_loader.rs')
s=p.read_text().replace('Path::new("/Applications").join(policy.app)', 'Path::new(env!("STAGED_APPLICATIONS")).join(policy.app)')
p.write_text(s)
p=pathlib.Path('src/meter.rs')
p.write_text(p.read_text().replace('    #[cfg(test)]\n    pub fn empty()', '    pub fn empty()'))
p=pathlib.Path('src/inline_monitor.rs')
p.write_text(p.read_text()+'\ninclude!("../scripts/clap-hardware.rs");\n')
p=pathlib.Path('src/main.rs')
p.write_text(p.read_text().replace('fn main()', 'fn cli_main()')+'''
fn main(){
  let result=std::thread::spawn(||{
      let r=std::panic::catch_unwind(audio::inline_monitor::hardware);
      dispatch2::DispatchQueue::main().exec_async(move||std::process::exit(if r.is_ok(){0}else{1}));
  });
  drop(result);
  unsafe extern "C" {fn CFRunLoopRun();}
  unsafe{CFRunLoopRun()}
}
''')
PY
export STAGED_APPLICATIONS=$(dirname "$stage")
cargo build --bin audiorouter --release --locked -j 3
cp target/release/audiorouter "$dir/audiorouter"
codesign --force --options runtime --timestamp=none --sign "${CODE_SIGN_IDENTITY:-Developer ID Application}" \
    --identifier audiorouter --entitlements scripts/audiorouter.entitlements "$dir/audiorouter"
codesign --verify --strict "$dir/audiorouter"
echo "Run $dir/audiorouter FRAMES SECONDS"
