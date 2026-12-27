//! The daemon discovers providers registered by installed drivers. A panel is
//! loaded only after verifying the app and the bytes of a private staged copy.
use super::*;
use sha2::{Digest, Sha256};
use std::{os::unix::fs::PermissionsExt, path::Path, process::Command};

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
fn valid(p: &Value) -> bool {
    let panel = &p["panelInfo"];
    let library = strval(&panel["Library"]);
    let hash = strval(&panel["LibrarySHA256"]);
    let signer = strval(&p["teamID"]);
    p["version"] == 1
        && p["panel"] == "AudioDeviceOptions"
        && panel["ABIVersion"] == 1
        && panel["SymbolPrefix"] == "audio_device_ui"
        && identifier(strval(&p["id"]))
        && identifier(strval(&panel["Identifier"]))
        && identifier(library)
        && library.ends_with(".dylib")
        && hash.len() == 64
        && hash.bytes().all(|c| c.is_ascii_hexdigit())
        && signer.len() == 10
        && signer
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}
// In-process images require a distribution role as well as a valid signature.
// Independent providers continue to use the declarative form and helper.
pub(crate) fn allowed(p: &Value) -> bool {
    let (bundle, module) = match p["id"].as_str() {
        Some("dev.amas.koe") => ("Koe.app", "KoeUI"),
        Some("dev.amas.audiorouter") => ("AudioRouter.app", "AudioRouterUI"),
        Some("dev.amas.appcapture") => ("AppCapture.app", "AppCaptureUI"),
        _ => return false,
    };
    p["teamID"] == "P5X9736J6B"
        && p["appPath"] == format!("/Applications/{bundle}")
        && p["panelInfo"]["Library"] == format!("{module}.dylib")
        && p["panelInfo"]["Identifier"] == format!("{}.{module}", strval(&p["id"]))
        && valid(p)
}

pub(crate) fn stage(p: &Value) -> Option<tempfile::TempDir> {
    let root = Path::new(p["appPath"].as_str()?);
    if !allowed(p)
        || root.parent() != Some(Path::new("/Applications"))
        || root.extension()?.to_str() != Some("app")
    {
        return None;
    }
    verify_copy(root, p)
}
fn verify_copy(root: &Path, p: &Value) -> Option<tempfile::TempDir> {
    if !valid(p) || !std::fs::symlink_metadata(root).ok()?.is_dir() {
        return None;
    }
    let team = p["teamID"].as_str()?;
    if !verified(root, p["id"].as_str()?, team) {
        return None;
    }
    let panel = &p["panelInfo"];
    let source = root
        .join("Contents/Frameworks")
        .join(panel["Library"].as_str()?);
    let meta = std::fs::symlink_metadata(&source).ok()?;
    if !meta.is_file() || meta.len() > 128 * 1024 * 1024 {
        return None;
    }
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .ok()?;
    let file = dir.path().join("panel.dylib");
    std::fs::copy(&source, &file).ok()?;
    let digest = format!("{:x}", Sha256::digest(std::fs::read(&file).ok()?));
    (digest.eq_ignore_ascii_case(panel["LibrarySHA256"].as_str()?)
        && verified(&file, panel["Identifier"].as_str()?, team))
    .then_some(dir)
}
fn verified(path: &Path, id: &str, team: &str) -> bool {
    let req = format!(
        r#"-R=anchor apple generic and identifier "{id}" and certificate leaf[subject.OU] = "{team}" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#
    );
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--all-architectures", &req])
        .arg(path)
        .output()
        .is_ok_and(|o| o.status.success())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn declaration_rejects_unsupported_abi_and_unsafe_paths() {
        let original = json!({"version":1,"id":"example.fixture","teamID":"1234567890","panel":"AudioDeviceOptions","appPath":"/Applications/Example.app","panelInfo":{"ABIVersion":1,"Library":"Example.dylib","Identifier":"example.fixture.panel","SymbolPrefix":"audio_device_ui","LibrarySHA256":"0".repeat(64)}});
        assert!(valid(&original));
        assert!(!allowed(&original));
        let mut official = original.clone();
        official["teamID"] = json!("P5X9736J6B");
        assert!(!allowed(&official));
        official["id"] = json!("dev.amas.koe");
        official["appPath"] = json!("/Applications/Koe.app");
        official["panelInfo"]["Library"] = json!("KoeUI.dylib");
        official["panelInfo"]["Identifier"] = json!("dev.amas.koe.KoeUI");
        assert!(allowed(&official));
        let legacy = dimensions(&official);
        assert_eq!(manager_size(&official), None);
        official["panelInfo"]["ManagerContentSize"] = json!({"Width":320,"Height":198});
        assert_eq!(manager_size(&official), Some([320, 198]));
        assert_eq!(dimensions(&official), legacy);
        official["panelInfo"]["ManagerContentSize"]["Width"] = json!(0);
        assert_eq!(manager_size(&official), None);
        official["panelInfo"]["PreferredContentSize"] = json!({"Width":360,"Height":250});
        official["panelInfo"]["MinimumContentSize"] = json!({"Width":320,"Height":250});
        assert_eq!(dimensions(&official), [360., 250., 320., 250.]);
        for invalid in [
            json!(0),
            json!(361),
            json!(-1),
            json!(320.5),
            json!("320"),
            Value::Null,
        ] {
            official["panelInfo"]["MinimumContentSize"]["Width"] = invalid;
            assert_eq!(dimensions(&official), legacy);
        }
        official["panelInfo"]["Library"] = json!("AudioNode.dylib");
        assert!(!allowed(&official));
        for (key, value) in [
            ("ABIVersion", json!(2)),
            ("Library", json!("../foo.dylib")),
            ("Identifier", json!("x OR y")),
            ("SymbolPrefix", json!("other")),
            ("LibrarySHA256", json!("")),
        ] {
            let mut p = original.clone();
            p["panelInfo"][key] = value;
            assert!(!valid(&p));
        }
    }
    #[::core::prelude::v1::test]
    fn signed_fixture_matches_declared_digest() {
        let Some(root) = std::env::var_os("AR_TEST_SIGNED_DEVICE_APP") else {
            return;
        };
        let path = Path::new(&root);
        let plist = Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(path.join("Contents/Info.plist"))
            .output()
            .unwrap();
        let info: Value = serde_json::from_slice(&plist.stdout).unwrap();
        let mut p = json!({"id":info["CFBundleIdentifier"],"teamID":"P5X9736J6B","version":1,"panel":"AudioDeviceOptions","panelInfo":info["AudioDeviceOptions"]});
        let staged = verify_copy(path, &p).unwrap();
        p["panelInfo"]["LibrarySHA256"] = json!("0".repeat(64));
        assert!(verify_copy(path, &p).is_none());
        crate::device_ui::load(staged).unwrap();
    }
}

pub(crate) fn manager_size(p: &Value) -> Option<[u64; 2]> {
    let size = &p["panelInfo"]["ManagerContentSize"];
    let width = size["Width"].as_u64()?;
    let height = size["Height"].as_u64()?;
    (allowed(p) && (280..=1200).contains(&width) && (120..=900).contains(&height))
        .then_some([width, height])
}

pub(crate) fn dimensions(p: &Value) -> [f32; 4] {
    const LEGACY: [f32; 4] = [430., 465., 370., 335.];
    if !allowed(p) || !valid(p) {
        return LEGACY;
    }
    let panel = &p["panelInfo"];
    let read = |key: &str| {
        let width = panel[key]["Width"].as_u64()?;
        let height = panel[key]["Height"].as_u64()?;
        ((280..=1200).contains(&width) && (120..=900).contains(&height))
            .then_some((width as f32, height as f32))
    };
    match (read("PreferredContentSize"), read("MinimumContentSize")) {
        (Some((w, h)), Some((mw, mh))) if mw <= w && mh <= h => [w, h, mw, mh],
        _ => LEGACY,
    }
}
