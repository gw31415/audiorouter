//! Resolve only signed declarations. Discovery never opens a library or starts an app.
use super::*;
use crate::distribution::mac::EFFECT_DRIVER;
use serde_json::{Value, json};

fn plist(info: &Dict) -> Option<CFRetained<Dict>> {
    // SAFETY: process-lifetime Security.framework key.
    dictionary(info.get(unsafe { &*kSecCodeInfoPList })?)
}
fn panel(p: &Dict) -> Option<Value> {
    let d = dictionary(p.get(&CFString::from_str("AudioDeviceOptions"))?)?;
    let version = d
        .get(&CFString::from_str("ABIVersion"))?
        .downcast::<CFNumber>()
        .ok()?
        .as_i32()?;
    let mut out = json!({"ABIVersion":version});
    for k in ["Library", "Identifier", "SymbolPrefix", "LibrarySHA256"] {
        out[k] = json!(string(&d, k)?);
    }
    for key in [
        "PreferredContentSize",
        "MinimumContentSize",
        "ManagerContentSize",
    ] {
        if let Some(size) = d.get(&CFString::from_str(key)).and_then(dictionary) {
            for field in ["Width", "Height"] {
                if let Some(value) = size
                    .get(&CFString::from_str(field))
                    .and_then(|n| n.downcast::<CFNumber>().ok())
                    .and_then(|n| n.as_i32())
                {
                    out[key][field] = json!(value);
                }
            }
        }
    }
    Some(out)
}
pub(crate) fn declaration(app: &Path, hal: &Path) -> Option<Value> {
    if std::env::var_os("AUDIOROUTER_HOME").is_some() || !hal.ancestors().all(root_owned) {
        return None;
    }
    let paths = fs::read_dir(hal)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "driver") && root_owned(path));
    verify_declaration(app, paths)
}

pub(crate) fn verify_declaration(
    app: &Path,
    drivers: impl Iterator<Item = PathBuf>,
) -> Option<Value> {
    let resource = app.join("Contents/Resources/AudioRouterDeviceProvider.json");
    let meta = resource.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 65536 || app.symlink_metadata().ok()?.is_symlink() {
        return None;
    }
    let req = developer_id()?;
    let info = signing_info(app, &req)?;
    let p = plist(&info)?;
    let id = signed_id(&info)?;
    let signer = team(&info)?;
    let mut bytes = vec![];
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK)
        .open(resource)
        .ok()?
        .take(65537)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 65536 || sha256(&bytes)? != string(&p, "AudioRouterDeviceProviderSHA256")? {
        return None;
    }
    let mut v: Value = serde_json::from_slice(&bytes).ok()?;
    if v["id"] != id || v["version"] != 1 || string(&p, "CFBundleIdentifier")? != id {
        return None;
    }
    let driver = v["driver"].as_str()?;
    let official = match id.as_str() {
        "dev.amas.virtualmix" => {
            signer == TEAM
                && driver == "dev.amas.virtualmix.driver"
                && v["transport"] == "builtin"
                && v["kinds"][0]["id"] == "virtual"
                && v["kinds"][0]["uidPrefix"] == crate::virtual_devices::UID_PREFIX
                && app.file_name()? == "VirtualMix.app"
        }
        EFFECT_ID => {
            signer == TEAM
                && driver == EFFECT_DRIVER
                && v["transport"] == "fixed"
                && app.file_name()? == EFFECT_APP
        }
        _ if service_policy(&id).is_some() => {
            let policy = service_policy(&id)?;
            signer == TEAM
                && driver == policy.driver
                && v["transport"] == "service"
                && v["service"] == "AudioDeviceService"
                && app.file_name()? == policy.app
                && policy.selection == v.get("selection").is_some()
        }
        _ => false,
    };
    if !official
        && (id.starts_with("dev.amas.")
            || driver.starts_with("dev.amas.")
            || !matches!(v["transport"].as_str()?, "helper" | "fixed"))
    {
        return None;
    }
    let mut matching = drivers.filter_map(|path| {
        let d = signing_info(&path, &req)?;
        (signed_id(&d)? == driver).then_some(d)
    });
    let d = matching.next()?;
    if matching.next().is_some()
        || team(&d)? != signer
        || ((!official || v["transport"] == "service")
            && string(&*plist(&d)?, "AudioRouterDeviceProviderID")? != id)
    {
        return None;
    }
    v["serviceInfo"] = if v["transport"] == "service" {
        let manifest = dictionary(p.get(&CFString::from_str("AudioDeviceService"))?)?;
        if manifest
            .get(&CFString::from_str("ABIVersion"))?
            .downcast::<CFNumber>()
            .ok()?
            .as_i32()?
            != 1
        {
            return None;
        }
        json!({"Library": string(&manifest,"Library")?, "Identifier":string(&manifest,"Identifier")?,
            "LibrarySHA256":string(&manifest,"LibrarySHA256")?})
    } else {
        Value::Null
    };
    v["appPath"] = json!(app.to_str()?);
    v["teamID"] = json!(signer);
    v["panelInfo"] = if v["panel"] == "AudioDeviceOptions" {
        panel(&p).unwrap_or_default()
    } else {
        Value::Null
    };
    Some(v)
}

// Validate the signed role before dispatch. The dashboard independently
// checks the declaration and verifies the actual library before loading.
pub(crate) fn panel_role(p: &Value) -> bool {
    let (bundle, module) = match p["id"].as_str() {
        Some(EFFECT_ID) => (EFFECT_APP, "KoeUI"),
        Some("dev.amas.appcapture") => ("AppCapture.app", "AppCaptureUI"),
        Some("dev.amas.virtualmix") => ("VirtualMix.app", "VirtualMixUI"),
        _ => return false,
    };
    let m = &p["panelInfo"];
    p["teamID"] == TEAM
        && p["appPath"] == format!("/Applications/{bundle}")
        && p["panel"] == "AudioDeviceOptions"
        && m["ABIVersion"] == 1
        && m["SymbolPrefix"] == "audio_device_ui"
        && m["Library"] == format!("{module}.dylib")
        && m["Identifier"] == format!("{}.{module}", p["id"].as_str().unwrap())
        && m["LibrarySHA256"]
            .as_str()
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}
// Only the approved control role may run its settings helper automatically.
pub(crate) fn standalone_role(p: &Value, uid: &str) -> bool {
    let Some(policy) = role(uid) else {
        return false;
    };
    policy.control.is_some()
        && p["transport"] == "fixed"
        && p["id"] == policy.bundle
        && p["driver"] == policy.driver
        && p["teamID"] == TEAM
        && p["appPath"] == format!("/Applications/{}", policy.app)
        && p["standalone"].is_object()
}
pub(crate) fn verified_helper(path: &Path, v: &Value) -> bool {
    developer_id()
        .and_then(|req| signing_info(path, &req))
        .is_some_and(|i| {
            signed_id(&i)
                == Some(format!(
                    "{}.AudioRouterDeviceProvider",
                    v["id"].as_str().unwrap_or_default()
                ))
                && team(&i).as_deref() == v["teamID"].as_str()
        })
}

// Distribution policy. A signed declaration alone never grants permission
// to execute native code, even to another app signed by our own team.
#[derive(Clone, Copy)]
pub(crate) struct ServicePolicy {
    pub selection: bool,
    app: &'static str,
    pub bundle: &'static str,
    pub driver: &'static str,
    module: &'static str,
}
const SERVICES: &[ServicePolicy] = &[ServicePolicy {
    selection: true,
    app: "AppCapture.app",
    bundle: crate::distribution::SELECTION_ID,
    driver: "dev.amas.appcapture.driver",
    module: "AppCaptureService",
}];
pub(crate) fn service_policy(id: &str) -> Option<&'static ServicePolicy> {
    SERVICES.iter().find(|s| s.bundle == id)
}
impl ServicePolicy {
    // Cheap disappearance check between full signature validations. Presence
    // never substitutes for verifying the signed declaration and HAL owner.
    pub fn present(&self) -> bool {
        std::env::var_os("AUDIOROUTER_HOME").is_none()
            && Path::new("/Applications").join(self.app).is_dir()
            && Path::new("/Library/Audio/Plug-Ins/HAL")
                .join(format!("{}.driver", self.app.trim_end_matches(".app")))
                .is_dir()
    }
    pub fn discover(&self) -> Option<Value> {
        if std::env::var_os("AUDIOROUTER_HOME").is_some()
            || !crate::status_item::MENU_RUNNING.load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        let host = signing_info(exe.ancestors().nth(3)?, &*developer_id()?)?;
        if signed_id(&host)? != "dev.amas.audiorouter.menu" || team(&host)? != TEAM {
            return None;
        }
        declaration(
            &Path::new("/Applications").join(self.app),
            Path::new("/Library/Audio/Plug-Ins/HAL"),
        )
    }
    pub fn load(&self, provider: &Value) -> Option<Library> {
        let m = &provider["serviceInfo"];
        if provider["id"] != self.bundle
            || provider["teamID"] != TEAM
            || provider["driver"] != self.driver
            || provider["service"] != "AudioDeviceService"
            || m["Identifier"] != format!("{}.{}", self.bundle, self.module)
            || m["Library"] != format!("{}.dylib", self.module)
        {
            return None;
        }
        let digest = CFString::from_str(m["LibrarySHA256"].as_str()?);
        let manifest = Dict::from_slices(&[&CFString::from_str("LibrarySHA256")], &[&digest]);
        signed_library(
            Path::new(provider["appPath"].as_str()?),
            &*developer_id()?,
            &manifest,
            self.bundle,
            self.module,
        )
    }
}
#[cfg(test)]
pub(crate) fn staged_service(app: &Path, driver: &Path) -> Option<Library> {
    let p = verify_declaration(app, std::iter::once(driver.to_owned()))?;
    service_policy(p["id"].as_str()?)?.load(&p)
}

// The deployed fixed device predates provider-namespaced UIDs. The caller
// has already checked the signed product role, driver, and actual HAL owner.
pub(crate) fn legacy_fixed_uid(id: &str, uid: &str) -> bool {
    role(uid).is_some_and(|r| r.bundle == id && r.legacy)
}

// Read the sealed Info.plist from the very SecStaticCode that passed
// validation, never via a second filesystem lookup or helper process.
pub(crate) fn control_manifest(uid: &str) -> Option<Value> {
    let policy = role(uid)?;
    policy.control?;
    let driver = signed_driver(policy.driver, &*developer_id()?)?;
    let manifest = dictionary(plist(&driver)?.get(&CFString::from_str("AudioControlProvider"))?)?;
    let fields = control_fields(&manifest)?;
    (fields["uid"] == uid).then_some(fields)
}

fn control_fields(manifest: &Dict) -> Option<Value> {
    use objc2_core_foundation::CFArray;
    let uid = string(manifest, "uid")?;
    let ui = string(manifest, "ui")?;
    let version = manifest
        .get(&CFString::from_str("version"))?
        .downcast::<CFNumber>()
        .ok()?
        .as_i32()?;
    let policy = role(&uid)?;
    if version != 1 || policy.bundle != ui {
        return None;
    }
    let array = manifest
        .get(&CFString::from_str("parameters"))?
        .downcast::<CFArray>()
        .ok()?;
    // SAFETY: all values in a signed property list are CFType objects.
    let fields: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(array) };
    let transport = match manifest.get(&CFString::from_str("transport")) {
        None if policy.legacy => "AC01".to_owned(),
        None => return None, // legacy signed role
        Some(value) => value.downcast::<CFString>().ok()?.to_string(),
    };
    if fields.len() > 64 {
        return None;
    }
    let mut parameters = Vec::new();
    for item in fields.to_vec() {
        let field = dictionary(item)?;
        let number = |key| {
            field
                .get(&CFString::from_str(key))?
                .downcast::<CFNumber>()
                .ok()?
                .as_f64()
        };
        let (min, max) = (number("min")?, number("max")?);
        if !min.is_finite() || !max.is_finite() || min > max {
            return None;
        }
        parameters.push(json!({"id":string(&field,"id")?, "min":min, "max":max}));
    }
    if policy.control != Some(transport.as_str())
        || transport != "AC01"
        || !crate::provider::ac01_supported(parameters.len())
        || parameters[0]["id"] == parameters[1]["id"]
    {
        return None;
    }
    Some(json!({"uid":uid,"parameters":parameters,"transport":transport}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::CFArray;

    #[test]
    #[ignore = "requires a staged Developer ID signed VirtualMix distribution"]
    fn staged_virtualmix() {
        let root = PathBuf::from(std::env::var_os("VIRTUALMIX_STAGE").unwrap());
        let mut p = verify_declaration(
            &root.join("VirtualMix.app"),
            std::iter::once(root.join("VirtualMix.driver")),
        )
        .unwrap();
        let fixture: Value =
            serde_json::from_str(include_str!("../../protocol/VirtualMix.fixture.json")).unwrap();
        assert_eq!(p["kinds"], fixture["kinds"]);
        p["appPath"] = json!("/Applications/VirtualMix.app");
        assert!(panel_role(&p));
    }

    #[test]
    fn control_fixture_requires_exact_identity_and_preserves_wire_order() {
        let field = |name: &str| {
            Dict::from_slices(
                &[
                    &CFString::from_str("id"),
                    &CFString::from_str("min"),
                    &CFString::from_str("max"),
                ],
                &[
                    &CFString::from_str(name),
                    &CFNumber::new_i32(-12),
                    &CFNumber::new_i32(12),
                ],
            )
        };
        let params = CFArray::from_objects(&[&*field("second"), &*field("first")]);
        let fixture = |uid, ui, version| {
            Dict::from_slices(
                &[
                    &CFString::from_str("uid"),
                    &CFString::from_str("ui"),
                    &CFString::from_str("version"),
                    &CFString::from_str("parameters"),
                ],
                &[
                    &CFString::from_str(uid),
                    &CFString::from_str(ui),
                    &CFNumber::new_i32(version),
                    &params,
                ],
            )
        };
        let fields = control_fields(&fixture("Koe_UID", EFFECT_ID, 1)).unwrap();
        assert_eq!(fields["parameters"][0]["id"], "second");
        assert_eq!(fields["parameters"][1]["min"], -12.0);
        assert!(control_fields(&fixture("Koe_UID", "org.example", 1)).is_none());
        assert!(control_fields(&fixture("other", EFFECT_ID, 1)).is_none());
        assert!(control_fields(&fixture("Koe_UID", EFFECT_ID, 2)).is_none());
    }
}
