use std::{env, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_forms)");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "macos" {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rustc-cfg=native_forms");
    println!("cargo:rerun-if-changed=src/native_management.h");
    println!("cargo:rerun-if-changed=src/patch_canvas.h");
    println!("cargo:rerun-if-changed=src/draft_settings.h");
    let mut objects = Vec::new();
    for name in ["native", "native_forms", "native_preset", "native_library"] {
        let source = format!("src/{name}.m");
        println!("cargo:rerun-if-changed={source}");
        let obj = out.join(format!("{name}.o"));
        assert!(
            Command::new("xcrun")
                .args([
                    "clang",
                    "-arch",
                    if env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "aarch64" {
                        "arm64"
                    } else {
                        "x86_64"
                    },
                    "-DHAS_FORMS=1",
                    "-fobjc-arc",
                    "-fblocks",
                    "-c",
                    &source,
                    "-o"
                ])
                .arg(&obj)
                .status()
                .unwrap()
                .success()
        );
        objects.push(obj);
    }
    let lib = out.join("libar_dialog.a");
    let _ = std::fs::remove_file(&lib);
    assert!(
        Command::new("ar")
            .arg("rcs")
            .arg(lib)
            .args(objects)
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ar_dialog");
    println!("cargo:rustc-link-lib=framework=AppKit");
}
