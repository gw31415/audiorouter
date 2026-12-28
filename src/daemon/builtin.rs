//! Adapter for the registry owned by this process. All writes still go through
//! virtuals(), including its file, routing, default-device and HAL checks.
use super::*;
use sha2::{Digest, Sha256};
// A snapshot of this registry, independent of unrelated graph/meter changes.
// Keep the integer exact even for clients decoding JSON numbers as doubles.
fn revision(c: &Controller) -> u64 {
    let bytes = serde_json::to_vec(&(c.virtual_sample_rate, &c.virtual_devices)).unwrap();
    u64::from_be_bytes(Sha256::digest(bytes)[..8].try_into().unwrap()) >> 11
}

fn device(d: &Value, rev: u64, rate: u32) -> Value {
    let mut row = d.clone();
    row["kind"] = json!("virtual");
    row["revision"] = json!(rev);
    row["inputs"] = d["channels"].clone();
    row["outputs"] = d["channels"].clone();
    row["rate"] = json!(rate);
    row["values"] = json!({"name":d["name"],"channels":d["channels"],"input_only":d["input_only"]==true,"published":d["published"]!=false,"low_latency":d["low_latency"],"limiter":d["limiter"]});
    row
}

pub(super) fn catalog(c: &Controller, mut provider: Value) -> Value {
    let rev = revision(c);
    provider["devices"] = Value::Array(
        c.virtual_devices
            .iter()
            .map(|d| device(d, rev, c.virtual_sample_rate))
            .collect(),
    );
    provider["error"] = c.stats["virtual_restore_error"].clone();
    provider
}

fn auto_id(c: &Controller, name: &str) -> String {
    let mut id = name.to_owned();
    for i in 2.. {
        if !c.virtual_devices.iter().any(|d| d["id"] == id) {
            break;
        }
        let suffix = format!("-{i}");
        let end = name.floor_char_boundary(127 - suffix.len());
        id = format!("{}{suffix}", &name[..end]);
    }
    id
}

fn prepare(c: &Controller, manifest: &Value, op: &str, a: &Value) -> Result<(&'static str, Value)> {
    ensure!(a["provider"] == manifest["id"], "unexpected provider");
    let create = op == "provider.create";
    let action = match op {
        "provider.create" => "virtual.create",
        "provider.update" | "provider.rename" => "virtual.update",
        "provider.remove" => "virtual.remove",
        _ => anyhow::bail!("unsupported provider operation"),
    };
    let mut args = json!({});
    if create {
        ensure!(
            a["kind"] == manifest["kinds"][0]["id"]
                && a.get("uid").is_none()
                && a.get("revision").is_none(),
            "invalid create target"
        );
        ensure!(
            a["request_id"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            "expected request_id"
        );
    } else {
        let uid = a["uid"].as_str().context("expected uid")?;
        let d = c
            .virtual_devices
            .iter()
            .find(|d| d["uid"] == uid)
            .context("conflict: device missing")?;
        ensure!(
            a["revision"].as_u64() == Some(revision(c)),
            "conflict: virtual devices changed"
        );
        args["uid"] = json!(uid);
        args["id"] = d["id"].clone();
        if op == "provider.remove" {
            ensure!(
                a.get("values").is_none_or(|v| v == &json!({})),
                "unexpected remove values"
            );
            return Ok((action, args));
        }
    }
    let fields = if create { "createFields" } else { "settings" };
    let values = providers::values(&manifest["kinds"][0][fields], &a["values"], create)?;
    let values = values.as_object().context("expected values")?;
    ensure!(!values.is_empty(), "empty values");
    ensure!(
        op != "provider.rename" || (values.len() == 1 && values.contains_key("name")),
        "expected only name"
    );
    if let Some(name) = values.get("name") {
        ensure!(
            !c.virtual_devices
                .iter()
                .any(|d| d["name"] == *name && d["id"] != args["id"]),
            "duplicate virtual name"
        );
    }
    for (key, value) in values {
        args[key] = value.clone();
    }
    if create {
        let name = args["name"].as_str().context("expected name")?;
        let id = args["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| auto_id(c, name));
        ensure!(virtual_devices::valid_id(&id), "invalid virtual id");
        args["id"] = json!(id);
    }
    Ok((action, args))
}

pub(super) fn command(c: &mut Controller, manifest: &Value, op: &str, a: &Value) -> Result<Value> {
    let (action, args) = prepare(c, manifest, op, a)?;
    c.virtuals(action, &args)?;
    if action == "virtual.remove" {
        return Ok(json!({"uid":args["uid"],"removed":true}));
    }
    let d = c
        .virtual_devices
        .iter()
        .find(|d| d["id"] == args["id"])
        .context("missing published device")?;
    Ok(device(d, revision(c), c.virtual_sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_edits_preserve_identity_and_check_snapshot_and_file() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../protocol/VirtualMix.fixture.json")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        let edit = |c: &mut Controller, op: &str, a: &Value| -> Result<Value> {
            let (action, args) = prepare(c, &manifest, op, a)?;
            c.edit_virtuals(action, &args, |_, _| Ok(|| {}))
        };
        let mut create = json!({"provider":"dev.amas.virtualmix","kind":"virtual","request_id":"unit","values":{"id":"record","name":"収録","channels":6,"input_only":true,"low_latency":false,"limiter":true}});
        edit(&mut c, "provider.create", &create).unwrap();
        let d = catalog(&c, manifest.clone())["devices"][0].clone();
        assert_eq!(d["outputs"], 6);
        assert_eq!(d["values"]["low_latency"], false);
        let mut q = json!({"provider":create["provider"],"uid":d["uid"],"revision":d["revision"],"values":{"name":"配信"}});
        edit(&mut c, "provider.rename", &q).unwrap();
        assert!(prepare(&c, &manifest, "provider.update", &q).is_err());
        let renamed = catalog(&c, manifest.clone())["devices"][0].clone();
        assert_eq!(renamed["uid"], d["uid"]);
        assert_eq!(renamed["id"], "record");
        assert_eq!(renamed["limiter"], true);
        assert_eq!(renamed["values"]["input_only"], true);
        create["values"] = json!({"name":"record"});
        assert_eq!(
            prepare(&c, &manifest, "provider.create", &create)
                .unwrap()
                .1["id"],
            "record-2"
        );
        q["revision"] = renamed["revision"].clone();
        for invalid in [
            json!({"channels":17}),
            json!({"id":"swap"}),
            json!({"name":" "}),
            json!({"limiter":1}),
        ] {
            q["values"] = invalid;
            assert!(prepare(&c, &manifest, "provider.update", &q).is_err());
        }
        q["values"] = json!({});
        let file = root.join("virtual.toml");
        let saved = fs::read(&file).unwrap();
        fs::write(&file, "").unwrap();
        assert!(
            edit(&mut c, "provider.remove", &q)
                .unwrap_err()
                .to_string()
                .contains("conflict")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "");
        fs::write(&file, saved).unwrap();
        edit(&mut c, "provider.remove", &q).unwrap();
        assert!(c.virtual_devices.is_empty());
        edit(&mut c, "provider.create", &create).unwrap();
        q["revision"] = json!(revision(&c));
        assert!(prepare(&c, &manifest, "provider.remove", &q).is_err());
    }
}
