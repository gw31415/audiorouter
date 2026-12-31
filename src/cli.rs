use crate::success;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    time::Duration,
};
fn parse_value(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| json!(s))
}
fn input(path: &str) -> Result<String> {
    let mut s = String::new();
    let mut file: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(std::fs::File::open(path)?)
    };
    (&mut file)
        .take(audiorouter::LIMIT)
        .read_to_string(&mut s)?;
    ensure!(s.len() < audiorouter::LIMIT as usize, "input too large");
    Ok(s)
}
fn parse_key_value(args: &mut Value, s: &str) -> Result<()> {
    ensure!(
        args.get("set").is_none_or(Value::is_object),
        "set must be an object"
    );
    let (key, val) = s.split_once('=').context("expected key=value")?;
    ensure!(
        !key.is_empty() && args["set"].get(key).is_none(),
        "empty or duplicate key"
    );
    args["set"][key] = parse_value(val);
    Ok(())
}
fn parse(tokens: Vec<String>) -> Result<Value> {
    let mut words = vec![];
    let mut args = json!({});
    let mut req = json!({"api_version":1});
    let mut tokens = tokens.into_iter();
    while let Some(w) = tokens.next() {
        let mut next = || {
            tokens
                .next()
                .with_context(|| format!("missing argument after {w}"))
        };
        match w.as_str() {
            "--json" | "--ndjson" => (),
            "--input" => {
                let supplied: Value = serde_json::from_str(&input(&next()?)?)?;
                for (k, v) in supplied.as_object().context("expected json object")? {
                    ensure!(args.get(k).is_none(), "duplicate argument {k}");
                    args[k] = v.clone();
                }
            }
            "--stdin" => args["source"] = json!(input("-")?),
            "--set" => parse_key_value(&mut args, &next()?)?,
            "--if-revision" => req["if_revision"] = json!(next()?.parse::<u64>()?),
            "--wait" => req["wait"] = json!(next()?),
            "--timeout-ms" => req["timeout_ms"] = json!(next()?.parse::<u64>()?),
            "--request-id" => req["request_id"] = json!(next()?),
            "--detail" | "--dry-run" | "--now" | "--source" | "--resolved" | "--force"
            | "--overwrite" | "--all" => args[w[2..].replace('-', "_")] = json!(true),
            "--inventory" => args["inventory"] = serde_json::from_str(&input(&next()?)?)?,
            "--name" | "--uid" => args[&w[2..]] = json!(next()?),
            "--bundle-ids" | "--mute" => {
                args[w[2..].replace('-', "_")] = serde_json::from_str(&next()?)?
            }
            "--format"
            | "--device"
            | "--from"
            | "--to"
            | "--sample-rate"
            | "--channels"
            | "--mode"
            | "--since"
            | "--selection-generation"
            | "--inventory-generation"
            | "--limiter"
            | "--low-latency"
            | "--path"
            | "--value"
            | "--hash" => args[w[2..].replace('-', "_")] = parse_value(&next()?),
            _ if w.starts_with("--") => bail!("unknown option {w}"),
            _ => words.push(w),
        }
    }
    let mut it = words.into_iter();
    let first = it.next().unwrap_or_else(|| "status".into());
    let op = match first.as_str() {
        "rpc" => it.next().context("rpc METHOD --input -")?,
        "status" | "events" | "logs" | "metrics" | "doctor" | "dashboard" | "tui" | "schema"
        | "capabilities" | "batch" | "completions" => first,
        _ => format!(
            "{}.{}",
            first,
            it.next().context("expected subcommand")?.replace('-', "_")
        ),
    };
    ensure!(
        !(op == "events" || op.ends_with(".watch")) || req.get("request_id").is_none(),
        "--request-id is only valid for a single request, not events or watch"
    );
    let mut pos = it.collect::<Vec<_>>();
    if op == "param.set" && pos.iter().any(|s| s.contains('=')) {
        for s in pos.drain(..) {
            parse_key_value(&mut args, &s)?;
        }
    }
    if let Some(id) = pos.first() {
        ensure!(args.get("id").is_none(), "duplicate argument id");
        args["id"] = json!(id);
    }
    if let Some(s) = pos.get(1) {
        match op.as_str() {
            "scene.rename" | "scene.duplicate" | "preset.duplicate" | "virtual.create"
            | "virtual.update" => {
                ensure!(
                    args.get("name").is_none() && args.get("value").is_none(),
                    "duplicate name"
                );
                args["name"] = json!(s);
            }
            "param.set" => {
                ensure!(
                    args.get("value").is_none() && args["set"].get(&pos[0]).is_none(),
                    "duplicate parameter"
                );
                args.as_object_mut().unwrap().remove("id");
                parse_key_value(&mut args, &format!("{}={s}", pos[0]))?;
            }
            "source.put" | "preset.create" | "preset.update" => {
                ensure!(args.get("source").is_none(), "duplicate source");
                args["source"] = json!(s);
            }
            _ => bail!("unexpected positional argument {s}"),
        }
    }
    ensure!(pos.len() <= 2, "unexpected positional arguments");
    ensure!(args.is_object(), "method arguments must be a JSON object");
    req["op"] = json!(op);
    req["args"] = args;
    Ok(req)
}
pub fn run(tokens: Vec<String>) -> Result<Value> {
    if tokens.iter().any(|s| s == "--help" || s == "-h") {
        println!(
            "AudioRouter {}\n\naudiorouter [COMMAND [ACTION] [ID]] [--set KEY=VALUE] [--json]\naudiorouter rpc METHOD --input - [--if-revision N] [--request-id ID]\naudiorouter events [--since CURSOR] --ndjson\n\nSetup\n  audiorouter composite plan|verify FILE --json\n  audiorouter service enable --now\n  audiorouter config init\n  audiorouter device list --json\n  audiorouter virtual list --json\n  audiorouter config plan --json\n  audiorouter config reload\n  audiorouter preset form record --json\n  audiorouter preset apply record --set input_device=ENDPOINT_ID --set output_device=@auto\n  audiorouter route list\n  audiorouter scene save quiet\n\nOptions\n  --input FILE|-     read a JSON argument object\n  --stdin            read source from stdin\n  --set KEY=VALUE    set a parameter, repeatable\n  --dry-run          preview a supported operation without applying\n  --hash TOKEN       source.read hash for replacing or deleting a file\n  --if-revision N    reject stale edits\n  --request-id ID    deduplicate single requests (excludes events and watch)\n  --wait STAGE       accepted, applied, flowing [--timeout-ms N]\n  --json             one structured response, including errors\n  --ndjson           line-delimited watch output\n  --source           print raw source for view get or source read\n  --inventory FILE   simulated inventory for config test\n\nLocal: service status/start/stop/restart/enable/disable [--now], dashboard, tui\nUse schema --json for method arguments. Daemon methods:\n{}",
            env!("APP_VERSION"),
            crate::daemon::operations().join("  ")
        );
        return Ok(Value::Null);
    }
    if tokens.iter().any(|s| s == "--version" || s == "-V") {
        println!("audiorouter {}", env!("APP_VERSION"));
        return Ok(Value::Null);
    }
    if tokens.first().is_some_and(|s| s == "composite")
        && tokens
            .get(1)
            .is_some_and(|s| matches!(s.as_str(), "plan" | "verify"))
    {
        ensure!(
            matches!(tokens.len(), 3 | 4)
                && matches!(tokens[1].as_str(), "plan" | "verify")
                && tokens.get(3).is_none_or(|s| s == "--json"),
            "usage: audiorouter composite plan|verify FILE [--json]"
        );
        let src = input(&tokens[2])?;
        ensure!(src.len() <= 1024 * 1024, "definition too large");
        let definition = audiorouter::library::parse(&src)?;
        let instance = audiorouter_core::composite::Instance {
            id: definition.id.clone(),
            definition,
            values: Default::default(),
        };
        if tokens[1] == "verify" {
            return verify_composite(instance);
        }
        use sha2::{Digest, Sha256};
        return Ok(success(
            json!({"id":instance.id,"revision":instance.definition.revision,"digest":format!("sha256:{:x}",Sha256::digest(src.as_bytes())),"plan":instance.compile()?}),
        ));
    }
    let mut msg = parse(tokens)?;
    let op = msg["op"].as_str().unwrap().to_string();
    let stage = msg.as_object_mut().unwrap().remove("wait").or_else(|| {
        (op == "operation.wait").then(|| {
            msg["args"]
                .get("stage")
                .cloned()
                .unwrap_or(json!("applied"))
        })
    });
    let timeout = msg
        .as_object_mut()
        .unwrap()
        .remove("timeout_ms")
        .and_then(|t| t.as_u64())
        .unwrap_or(5000);
    if let Some(stage) = stage {
        ensure!(
            matches!(stage.as_str(), Some("accepted" | "applied" | "flowing")) && timeout <= 300000,
            "expected --wait accepted|applied|flowing and --timeout-ms up to 300000"
        );
        ensure!(
            !op.starts_with("service.")
                && !matches!(op.as_str(), "dashboard" | "tui" | "events" | "completions")
                && !op.ends_with(".watch"),
            "unsupported wait for local command"
        );
        let (id, mut result) = if op == "operation.wait" {
            (
                msg["args"]["id"]
                    .as_str()
                    .context("expected request id")?
                    .to_owned(),
                Value::Null,
            )
        } else {
            if msg["request_id"].is_null() {
                msg["request_id"] = json!(format!(
                    "{:016x}",
                    getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?
                ))
            }
            let response = audiorouter::send(&msg)?;
            if response["ok"] != true {
                return Ok(response);
            }
            (msg["request_id"].as_str().unwrap().to_owned(), response)
        };
        let end = std::time::Instant::now() + Duration::from_millis(timeout);
        let mut args = json!({"id":id,"stage":stage});
        loop {
            let observation = audiorouter::request("operation.wait", args.clone())?;
            if observation["ok"] != true || observation["data"]["ready"] == true {
                if observation["ok"] != true || result.is_null() {
                    return Ok(observation);
                }
                result["observation"] = observation["data"].clone();
                return Ok(result);
            }
            if args["baseline"].is_null() {
                args["baseline"] = observation["data"]["cursors"].clone()
            }
            if std::time::Instant::now() >= end {
                return Ok(
                    json!({"api_version":1,"ok":false,"request_id":id,"error":{"code":"timeout","message":"operation accepted, wait deadline elapsed"}}),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if op.starts_with("service.") {
        ensure!(
            msg["args"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| k == "now" && matches!(op.as_str(), "service.enable" | "service.disable")),
            "unexpected service arguments"
        );
        return crate::service::run(&op, &msg["args"]);
    }
    match op.as_str() {
        "dashboard" => {
            crate::dashboard::launch(None)?;
            return Ok(success(json!({"launched":true})));
        }
        "tui" => return crate::tui::run(),
        "schema" | "capabilities" => return Ok(success(crate::daemon::schema())),
        "completions" => {
            let compressed: &[u8] = match msg["args"]["id"].as_str().unwrap_or("zsh") {
                "bash" => include_bytes!(concat!(env!("OUT_DIR"), "/bash")),
                "elvish" => include_bytes!(concat!(env!("OUT_DIR"), "/elvish")),
                "fish" => include_bytes!(concat!(env!("OUT_DIR"), "/fish")),
                "powershell" => include_bytes!(concat!(env!("OUT_DIR"), "/powershell")),
                "zsh" => include_bytes!(concat!(env!("OUT_DIR"), "/zsh")),
                other => bail!("invalid variant: {other}"),
            };
            let script = miniz_oxide::inflate::decompress_to_vec(compressed)
                .map_err(|_| anyhow::anyhow!("invalid embedded completion script"))?;
            io::stdout().write_all(&script)?;
            return Ok(Value::Null);
        }
        "events" | "meter.watch" | "device.watch" | "preset.watch" | "view.watch" => {
            let method = match op.as_str() {
                "meter.watch" => "meter.get",
                "device.watch" => "device.list",
                "preset.watch" => "status",
                "view.watch" => "view.tree",
                _ => "events",
            };
            msg["op"] = json!(method);
            let mut last = Value::Null;
            loop {
                let result = audiorouter::send(&msg)?;
                if result["ok"] != true {
                    return Ok(result);
                }
                if method == "events" {
                    for e in result["data"]["events"].as_array().unwrap() {
                        writeln!(io::stdout(), "{e}")?;
                    }
                    msg["args"]["since"] = result["data"]["cursor"].clone();
                } else if result != last {
                    writeln!(io::stdout(), "{result}")?;
                    last = result
                }
                std::thread::sleep(Duration::from_millis(if method == "meter.get" {
                    50
                } else {
                    250
                }));
            }
        }
        _ => (),
    }
    match audiorouter::send(&msg) {
        Err(e) if op == "status" && crate::service::offline(&e) => {
            Ok(success(json!({"running":false})))
        }
        other => Ok(other?),
    }
}

// Exercise the actual signed loader on the CLI main thread. No streams,
// device writes, daemon edits or configuration changes.
fn verify_composite(instance: audiorouter_core::composite::Instance) -> Result<Value> {
    let plan = instance.compile()?;
    let delay = plan.latency;
    let mut budget = 1 << 20;
    let mut voices = 4;
    let mut dsp = crate::composite::Prepared::prepare(plan, 15, &mut budget, || {
        ensure!(voices > 0, "too many Koe instances");
        voices -= 1;
        crate::composite::open_voice(15)
    })?;
    let mut peak = 0.0f32;
    let mut first = None;
    for i in 0..1024 {
        let input: [f32; 15] =
            std::array::from_fn(|k| ((15 * i + k + 1) as f32 * 0.027).sin() * 0.3);
        for (j, sample) in dsp.process(&input).iter().enumerate() {
            if *sample != 0. {
                first.get_or_insert(15 * i + j);
            }
            peak = peak.max(sample.abs());
        }
        ensure!(!dsp.failed(), "composite render failed");
    }
    Ok(success(
        json!({"peak":peak,"first_nonzero":first,"latency_frames":delay,"frames":15360,"id":instance.id}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streams_reject_cached_request_ids() {
        for cmd in [
            "events --since 1",
            "meter watch",
            "device watch",
            "preset watch",
            "view watch",
            "rpc meter.watch",
        ] {
            let parse_cmd = |line: &str| parse(line.split_whitespace().map(String::from).collect());
            assert!(parse_cmd(cmd).is_ok());
            assert!(
                parse_cmd(&format!("{cmd} --request-id fixed"))
                    .unwrap_err()
                    .to_string()
                    .contains("--request-id")
            );
        }
        assert_eq!(
            parse(vec!["status".into(), "--request-id".into(), "once".into()]).unwrap()["request_id"],
            "once"
        );
    }
    #[test]
    fn virtual_publish_preserves_review() {
        let request =
            |cmd: &str| parse(cmd.split_whitespace().map(String::from).collect()).unwrap();
        assert_eq!(request("virtual plan --json")["op"], "virtual.plan");
        let publish = request("virtual publish --hash sha256:abc --if-revision 42");
        assert_eq!(publish["op"], "virtual.publish");
        assert_eq!(publish["args"]["hash"], "sha256:abc");
        assert_eq!(publish["if_revision"], 42);
    }
    #[test]
    fn virtual_update_keeps_id_and_display_name_as_strings() {
        let req = parse(
            "virtual update 123 --name true --channels 4 --low-latency false --limiter true"
                .split_whitespace()
                .map(String::from)
                .collect(),
        )
        .unwrap();
        assert_eq!(req["op"], "virtual.update");
        assert_eq!(
            req["args"],
            json!({"id":"123","name":"true","channels":4,"low_latency":false,"limiter":true})
        );
    }
    #[test]
    fn positional_values_do_not_override_the_target_or_add_unrelated_fields() {
        let request = |cmd: &str| parse(cmd.split_whitespace().map(String::from).collect());
        assert_eq!(
            request("scene rename a 123").unwrap()["args"],
            json!({"id":"a","name":"123"})
        );
        assert_eq!(
            request("param set muted true").unwrap()["args"],
            json!({"set":{"muted":true}})
        );
        for cmd in [
            "scene delete a b",
            "route remove a b",
            "scene rename a b --name c",
            "param set muted true --set muted=false",
        ] {
            assert!(request(cmd).is_err(), "{cmd}");
        }
    }
    #[test]
    fn structured() {
        let req = parse(
            "preset apply voice --set pitch=-2 --set monitor=false --json --if-revision 9"
                .split_whitespace()
                .map(String::from)
                .collect(),
        )
        .unwrap();
        assert_eq!(req["args"]["set"], json!({"pitch":-2,"monitor":false}));
        assert_eq!(req["if_revision"], 9);
    }
}
