#[path = "src/operations.rs"]
mod operations;

// Build the command tree once. The daemon only needs a small decoder.
fn completions() {
    use clap::ValueEnum;
    use clap_complete::Shell;
    use std::{collections::BTreeMap, fs, path::PathBuf};
    println!("cargo:rerun-if-changed=src/operations.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for op in operations::operations() {
        let (name, sub) = op.split_once('.').unwrap_or((op, ""));
        let group = groups.entry(name).or_default();
        if !sub.is_empty() {
            group.push(clap::Command::new(sub));
        }
    }
    let cmd = clap::Command::new("audiorouter").subcommands(
        groups
            .into_iter()
            .map(|(name, subs)| clap::Command::new(name).subcommands(subs)),
    );
    for &shell in Shell::value_variants() {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut cmd.clone(), "audiorouter", &mut script);
        fs::write(
            out.join(shell.to_string()),
            miniz_oxide::deflate::compress_to_vec(&script, 6),
        )
        .unwrap();
    }
}

fn main() {
    completions();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        for input in [
            "src/denoise.c",
            "scripts/build-denoise.sh",
            "vendor/libspecbleach",
        ] {
            println!("cargo:rerun-if-changed={input}");
        }
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        assert!(
            std::process::Command::new("sh")
                .arg("scripts/build-denoise.sh")
                .arg(out.join("libspecbleach.dylib"))
                .status()
                .unwrap()
                .success()
        );
        for path in ["src/clap_host.c", "src/clap_host.h", "vendor/clap/include"] {
            println!("cargo:rerun-if-changed={path}");
        }
        cc::Build::new()
            .include("vendor/clap/include")
            .file("src/clap_host.c")
            .std("c11")
            .compile("inline_clap");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=CoreAudio");
    }
    println!("cargo:rerun-if-env-changed=APP_VERSION");
    // If APP_VERSION is explicitly set (e.g. by the release workflow), use it
    // directly.  This avoids a false "dirty" flag caused by the Cargo.toml
    // version-bump that the release workflow performs via set-version.sh.
    if let Ok(v) = std::env::var("APP_VERSION")
        && !v.is_empty()
    {
        println!("cargo:rustc-env=APP_VERSION={v}");
        return;
    }

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();

    // Bail out early when there is no .git directory — the crate is being
    // built from a source tarball (e.g. crates.io) where git metadata is
    // unavailable.  In that case Cargo.toml is the sole source of truth.
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let has_git = std::path::Path::new(&manifest_dir).join(".git").exists();
    if !has_git {
        println!("cargo:rustc-env=APP_VERSION={pkg_version}");
        return;
    }

    // Verify consistency: if a git tag exists, it must match Cargo.toml.
    let git_tag = std::process::Command::new("git")
        .args(["describe", "--tags", "--exact-match", "--match", "v[0-9]*"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string());

    if let Some(ref tag) = git_tag {
        let tag_version = tag.trim_start_matches('v');
        if tag_version != pkg_version
            && std::process::Command::new("git")
                .args(["status", "--porcelain"])
                .output()
                .is_ok_and(|o| o.stdout.is_empty())
        {
            panic!(
                "Version mismatch: git tag '{}' ({}) != Cargo.toml version '{}'.\n\
                 Run `scripts/set-version.sh {}` to sync Cargo.toml with the tag.",
                tag, tag_version, pkg_version, tag_version,
            );
        }
    }

    let base_version = pkg_version;

    let git_hash = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string());

    let is_tagged = std::process::Command::new("git")
        .args(["describe", "--exact-match", "--tags", "HEAD"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let is_dirty = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);

    let version = if is_tagged && !is_dirty {
        base_version
    } else {
        let mut suffix: Vec<String> = Vec::new();
        if let Some(hash) = git_hash {
            suffix.push(hash);
        }
        if is_dirty {
            suffix.push("dirty".to_string());
        }
        if suffix.is_empty() {
            base_version
        } else {
            format!("{}+{}", base_version, suffix.join("."))
        }
    };

    println!("cargo:rustc-env=APP_VERSION={version}");
    // Re-run when git state changes.
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/tags");
}
