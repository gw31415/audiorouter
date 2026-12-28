//! Composite control stays on the control thread. Use the same checked edit
//! paths as ordinary cables so that feedback, leases and the panic gate apply.
use super::*;
use audiorouter::{composite::Instance, library};

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().with_context(|| format!("expected {key}"))
}
impl Controller {
    pub(super) fn effect_command(&mut self, op: &str, a: &Value) -> Result<Value> {
        match op {
            "composite.inspect" | "composite.validate" => {
                let source = if op == "composite.inspect" {
                    let path = format!(
                        "composites/{}-{}.toml",
                        text(a, "id")?,
                        a["revision"].as_u64().context("expected revision")?
                    );
                    let f = self
                        .policy
                        .call("source.read", &json!({"id":path}))
                        .map_err(anyhow::Error::msg)?;
                    text(&f, "source")?.to_owned()
                } else {
                    text(a, "source")?.to_owned()
                };
                let definition = library::parse(&source)?;
                if op == "composite.inspect" {
                    ensure!(
                        definition.id == a["id"] && a["revision"] == definition.revision,
                        "definition identity mismatch"
                    );
                }
                let values = serde_json::from_value(a.get("values").cloned().unwrap_or(json!({})))?;
                let fx = Instance {
                    id: definition.id.clone(),
                    definition,
                    values,
                };
                let plan = fx.compile()?;
                Ok(
                    json!({"path":library::path(&fx.definition),"digest":library::digest(&source),"definition":fx.definition,"plan":plan}),
                )
            }
            "publication.bind" => self.bind_output(a),
            "instance.set" | "instance.reset" => {
                let id = text(a, "id")?;
                let cfg = self.config()?;
                let (index, r, position, fx) = cfg
                    .routes
                    .iter()
                    .enumerate()
                    .find_map(|(i, r)| {
                        if let Some(fx) = r.composite.as_deref().filter(|f| f.id == id) {
                            return Some((i, r, "input", fx));
                        }
                        cfg.output_fx
                            .get(&r.to)
                            .filter(|f| f.id == id)
                            .map(|fx| (i, r, "output", fx.as_ref()))
                    })
                    .context("missing instance")?;
                let mut args = json!({"index":index,"position":position,"from":r.from,"to":r.to});
                let d = &fx.definition;
                if op == "instance.reset" && self.uses_policy() {
                    args["reset"] = json!(true);
                } else {
                    let file = self
                        .policy
                        .call("source.read", &json!({"id":library::path(d)}))
                        .map_err(anyhow::Error::msg)?;
                    let src = text(&file, "source")?;
                    ensure!(library::parse(src)? == *d, "conflict: changed definition");
                    let mut values = json!(fx.values);
                    if op == "instance.set" {
                        for (k, v) in a["set"].as_object().context("expected control values")? {
                            values[k] = v.clone();
                        }
                    } else {
                        values = json!({});
                    }
                    args["instance"] = json!(id);
                    args["values"] = values;
                    args["digest"] = json!(library::digest(src));
                    args["id"] = json!(d.id);
                    args["revision"] = json!(d.revision);
                }
                self.command("composite.apply", &args)
            }
            _ => anyhow::bail!("unknown effect operation"),
        }
    }

    fn bind_output(&mut self, a: &Value) -> Result<Value> {
        let id = text(a, "id")?;
        let uid = text(a, "uid")?;
        ensure!(
            self.publication.get(id).is_some_and(|v| v == uid)
                && virtual_devices::published_ids(&self.dir, &self.root)?
                    .get(id)
                    .is_some_and(|v| v == uid),
            "conflict: virtual device was replaced"
        );
        let cfg = self.config()?;
        let i = a["index"].as_u64().context("expected index")? as usize;
        let r = cfg.routes.get(i).context("unknown route")?;
        ensure!(
            r.from == a["from"] && r.to == a["to"],
            "conflict: stale route"
        );
        ensure!(
            r.composite.is_some() && !cfg.output_fx.contains_key(&r.to),
            "select an input FX route without post-mix processing"
        );
        ensure!(
            !self.virtual_outputs(&cfg).values().any(|v| v == id),
            "conflict: destination already connected"
        );
        let endpoint = self.devices["outputs"]
            .as_array()
            .context("missing outputs")?
            .iter()
            .find(|dev| dev["uid"] == uid)
            .context("published output unavailable")?;
        let channels = endpoint["maxOutputChannels"]
            .as_u64()
            .context("missing output width")? as usize;
        ensure!((1..=16).contains(&channels), "unsupported output width");
        let alias = format!("id:{}", text(endpoint, "id")?);
        ensure!(
            binding(&cfg, &alias) == alias,
            "conflict: registered endpoint alias"
        );
        let mut route = r.clone();
        route.to = alias;
        route.from_channels = vec![1; channels];
        route.to_channels = (1..=channels).collect();
        self.command(
            "route.add",
            &json!({"route":route,"inventory_generation":self.inventory_generation}),
        )
    }
}
