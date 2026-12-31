//! Exercise the installed CLI/daemon boundary using only disconnected audio endpoints.
use serde_json::{Value, json};
use std::process::Command;
struct Session(tempfile::TempDir);
impl Session {
    fn cli(&self, words: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_audiorouter"))
            .args(words)
            .arg("--json")
            .env("AUDIOROUTER_HOME", self.0.path())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("{words:?}: {:?}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(out.status.success(), v["ok"] == true, "{words:?}: {v}");
        v
    }
    fn ok(&self, words: &[&str]) -> Value {
        let v = self.cli(words);
        assert_eq!(v["ok"], true, "{words:?}: {v}");
        v["data"].clone()
    }
    fn rpc(&self, op: &str, args: Value) -> Value {
        let f = self.0.path().join("rpc.json");
        std::fs::write(&f, args.to_string()).unwrap();
        self.cli(&["rpc", op, "--input", f.to_str().unwrap()])
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_audiorouter"))
            .args(["service", "stop"])
            .env("AUDIOROUTER_HOME", self.0.path())
            .output();
    }
}
#[test]
fn resident_roundtrip_with_disconnected_endpoints() {
    #[cfg(unix)]
    let base = std::path::PathBuf::from("/tmp");
    #[cfg(not(unix))]
    let base = std::env::temp_dir();
    let s = Session(tempfile::tempdir_in(base).unwrap());
    assert_eq!(s.ok(&["status"])["running"], false);
    s.ok(&["service", "start"]);
    s.ok(&["config", "init"]);
    s.ok(&["config", "reload"]);
    assert_eq!(s.ok(&["preset", "list"]), json!([]));
    support::example(&s.0.path().join("config"));
    s.ok(&["config", "init"]);
    s.ok(&["config", "reload"]);
    let schema = s.ok(&["schema"]);
    for op in ["preset.create", "preset.update"] {
        let method = &schema["methods"][op];
        assert_eq!(
            method["args"]["graph"],
            json!({"type":"object","required":false})
        );
        assert_eq!(method["args"]["source"]["required"], false);
        assert_eq!(method["one_of"], json!([["source"], ["graph"]]));
        assert_eq!(method["requires"]["format"], "source");
    }
    let graph = json!({"routes":[{"from":"mic","to":"speaker","from_channels":[1],"to_channels":[1],"gain_db":-42}]});
    for op in ["graph.apply", "graph.validate", "preset.create"] {
        assert_eq!(
            s.rpc(
                op,
                json!({"graph":graph,"id":"old","dry_run":op=="graph.apply"})
            )["ok"],
            false
        );
    }
    for op in [
        "assignment.list",
        "assignment.show",
        "assignment.set",
        "assignment.clear",
        "role.list",
        "startup.set",
        "startup.get",
        "startup.show",
        "mic.mute",
        "mic.unmute",
        "panic",
        "panic.clear",
    ] {
        assert!(schema["methods"].get(op).is_none());
        assert_eq!(
            s.rpc(op, json!({"id":"monitor","value":"123"}))["ok"],
            false
        );
    }
    assert_eq!(s.rpc("graph.apply", json!({"graph":[]}))["ok"], false);
    assert!(s.ok(&["status"]).get("panic").is_none());
    assert!(s.ok(&["status"]).get("muted").is_none());
    assert_eq!(
        s.cli(&["preset", "apply", "voice", "--dry-rnu"])["ok"],
        false
    );
    let initial = s.ok(&["status"]);
    let snapshot = &initial["snapshot"];
    assert_eq!(snapshot["preset"], "voice");
    assert_eq!(snapshot["scene"], "desk");
    assert_eq!(snapshot["selection"], json!({}));
    assert_eq!(snapshot["params"]["input_device"], "@none");
    assert_eq!(snapshot["params"]["output_device"], "@auto");
    assert_eq!(snapshot["graph"]["routes"], json!([]));
    assert_eq!(initial["runtime"]["state"], "stopped");
    let form = s.ok(&["preset", "form", "voice"]);
    assert_eq!(form["fields"], snapshot["form"]);
    for id in ["input_device", "output_device"] {
        assert!(form["fields"].as_array().unwrap().iter().any(|field| {
            field["id"] == id
                && field["type"] == "device"
                && field["visible"] != false
                && field["options"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|option| option["id"] == field["value"])
        }));
    }
    let plan = s.cli(&["preset", "apply", "voice", "--set", "pitch=1", "--dry-run"]);
    let id = plan["data"]["plan_id"].as_str().unwrap();
    assert_eq!(plan["data"]["preview"]["params"]["pitch"], 1);
    assert_eq!(plan["data"]["preview"]["scene"], Value::Null);
    assert_eq!(s.ok(&["status"])["snapshot"], *snapshot);
    let applied = s.cli(&[
        "plan",
        "apply",
        id,
        "--wait",
        "applied",
        "--request-id",
        "voice-plan",
    ]);
    assert_eq!(applied["observation"]["stage"], "applied", "{applied}");
    let after = s.ok(&["status"]);
    assert_eq!(after["snapshot"]["params"]["pitch"], 1);
    assert_eq!(after["snapshot"]["scene"], Value::Null);
    assert_eq!(after["snapshot"]["graph"]["routes"], json!([]));
    assert_eq!(
        s.ok(&["operation", "wait", "voice-plan", "--wait", "accepted"])["ready"],
        true
    );
    assert_eq!(
        s.cli(&["operation", "wait", "voice-plan", "--wait", "flowing"])["error"]["code"],
        "unverified"
    );
    let batch = json!({"operations":[{"op":"param.set","args":{"set":{"pitch":2}}},{"op":"param.set","args":{"set":{"formant":1}}}]});
    assert_eq!(s.rpc("batch", batch)["ok"], true);
    assert_eq!(s.ok(&["status"])["snapshot"]["params"]["pitch"], 2);
    assert_eq!(s.rpc("batch",json!({"operations":[{"op":"param.set","args":{"set":{"pitch":9}}},{"op":"engine.pause"}]}))["ok"],false);
    assert_eq!(s.ok(&["status"])["snapshot"]["params"]["pitch"], 2);
    assert_eq!(s.rpc("batch",json!({"operations":[{"op":"param.set","args":{"set":{"pitch":9}}},{"op":"param.set","args":{"set":{"formant":555}}}]}))["ok"],false);
    assert_eq!(s.ok(&["status"])["snapshot"]["params"]["pitch"], 2);
    for method in schema["operations"].as_array().unwrap() {
        assert!(schema["methods"][method.as_str().unwrap()].is_object());
    }
    assert_eq!(s.ok(&["route", "explain", "send"])["active"], false);
    let v = s.cli(&["param", "set", "pitch=3", "--request-id", "test"]);
    assert_eq!(
        v,
        s.cli(&["param", "set", "pitch=3", "--request-id", "test"])
    );
    assert_eq!(
        s.cli(&["param", "set", "pitch=4", "--request-id", "test"])["error"]["code"],
        "conflict"
    );
    // A synthetic managed route can be tested without assigning a real microphone.
    std::fs::write(
        s.0.path().join("config/presets/test.luau"),
        r#"
        return {version=1,params={pitch={type="number",default=3,min=-12,max=12,step=1}},build=function(ctx)
            local g=ctx:graph({})
            local fx=g:processor("voice_fx",{device="Koe",uid="Koe_UID",params={pitch=g:bind("pitch"),formant=0}})
            g:route("send","unavailable_test_source",fx.playback,{channels={{1,1}}})
            return g
        end}"#,
    )
    .unwrap();
    s.ok(&["config", "reload"]);
    s.ok(&["preset", "apply", "test"]);
    let mut managed = s.ok(&["graph", "get"]);
    assert_eq!(managed["routes"][0]["id"], "send");
    for command in ["get", "show", "export"] {
        let graph = s.ok(&["graph", command]);
        assert_eq!(graph, managed);
        let checked = s.rpc("graph.validate", json!({"graph":graph}));
        assert_eq!(checked["ok"], true, "{checked}");
        let preview = s.rpc(
            "graph.apply",
            json!({"graph":checked["data"],"dry_run":true}),
        );
        assert_eq!(preview["data"]["preview"], checked["data"]);
    }
    assert_eq!(s.rpc("graph.apply", json!({"graph":managed}))["ok"], true);
    assert_eq!(
        s.rpc("engine.set", json!({"set":{"buffer_size":32}}))["ok"],
        true
    );
    assert_eq!(
        s.ok(&["processor", "get", "voice_fx"])["params"]["pitch"],
        3
    );
    assert_eq!(
        s.ok(&["status"])["snapshot"]["graph"]["engine"]["buffer_size"],
        32
    );
    assert_eq!(s.ok(&["route", "show", "send"])["id"], "send");
    managed["routes"][0]["to"] = json!("other_destination");
    assert_eq!(
        s.rpc("graph.apply", json!({"graph":managed,"dry_run":true}))["error"]["code"],
        "conflict"
    );
    // Replacing an endpoint creates a different cable.
    managed["routes"][0].as_object_mut().unwrap().remove("id");
    assert_eq!(
        s.rpc("graph.apply", json!({"graph":managed,"dry_run":true}))["ok"],
        true
    );
    s.ok(&["param", "set", "pitch=4"]);
    assert_eq!(
        s.ok(&["processor", "get", "voice_fx"])["params"]["pitch"],
        4
    );
    assert_eq!(s.ok(&["engine", "show"])["buffer_size"], 32);
    assert_eq!(
        s.rpc("graph.apply", json!({"graph":{"routes":[]}}))["ok"],
        true
    );
    assert_eq!(s.cli(&["processor", "get", "voice_fx"])["ok"], false);
    let graph = json!({"routes":[{"id":"external","from":"id:missing_a","to":"id:missing_b","from_channels":[1],"to_channels":[1]}]});
    let checked = s.rpc("graph.validate", json!({"graph":graph}));
    assert_eq!(checked["ok"], true);
    let result = s.rpc("graph.apply", json!({"graph":checked["data"]}));
    assert_eq!(result["ok"], true);
    assert_eq!(s.ok(&["graph", "export"]), checked["data"]);
    s.ok(&["service", "stop"]);
    std::fs::write(s.0.path().join("state/unclean"), "running").unwrap();
    s.ok(&["service", "start"]);
    assert_eq!(s.ok(&["status"])["paused"], true);
    s.ok(&["engine", "resume"]);
    assert_eq!(s.ok(&["status"])["paused"], false);
    s.ok(&["engine", "pause"]);
    let new = s.0.path().join("other");
    std::fs::create_dir(&new).unwrap();
    s.ok(&["config", "use", new.to_str().unwrap()]);
    s.ok(&["service", "restart"]);
    let status = s.ok(&["status"]);
    assert_eq!(status["paused"], true);
    assert_eq!(status["snapshot"]["presets"], json!([]));
    assert_eq!(status["runtime"]["state"], "stopped");
    s.ok(&["service", "stop"]);
    assert_eq!(s.ok(&["status"])["running"], false);
}

mod support;
