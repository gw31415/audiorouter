//! At most one mute write is in flight. Only its own successful response,
//! paired with the immediately following status read, can advance the queue.
use super::*;
use std::collections::VecDeque;

pub(crate) fn is_mute(op: &str, args: &Value) -> bool {
    op == "route.set"
        && args["set"]["mute"].is_boolean()
        && args["set"].as_object().is_some_and(|set| set.len() == 1)
}
struct Toggle {
    id: String,
    target: Value,
    mute: bool,
}
#[derive(Default)]
pub(crate) struct Mutes(VecDeque<Toggle>);

fn target(status: &Value, id: &str) -> Option<Value> {
    let data = &status["data"];
    let snapshot = &data["snapshot"];
    let graph = &data["graph"];
    let i = list(&snapshot["routes"])
        .iter()
        .position(|r| r["id"] == id)?;
    if route_access::access(snapshot, i, false).mute.is_some() {
        return None;
    }
    let route = &graph["routes"][i];
    let endpoints = ["from", "to"].map(|side| {
        let alias = &route[side];
        list(&graph["devices"])
            .iter()
            .find(|d| d["name"] == *alias)
            .and_then(|d| d.get("device"))
            .unwrap_or(alias)
    });
    if !endpoints.iter().all(|v| v.is_string()) {
        return None;
    }
    Some(json!([
        snapshot["selection_generation"],
        data["inventory_generation"],
        endpoints,
        route["from_channels"],
        route["to_channels"],
        route["composite"],
        snapshot["routes"][i]["bindings"]["mute"]
    ]))
}
impl Dashboard {
    pub(crate) fn finish_mute(&mut self, reply: Result<u64, String>, next: &Value) {
        if self.live.mutes.0.is_empty() {
            return;
        }
        if let Err(error) = self.live.mutes.finish(reply, next, &self.tx) {
            crate::failure::report(None, &error);
            return;
        }
        // Mouse-down may precede the first response while mouse-up follows it.
        // Advance only an uncommitted click on the identical connection.
        if let Some(gesture) = self.gesture.as_mut()
            && !gesture.moved
            && gesture.live.is_none()
            && gesture.revision == self.state.status["revision"]
            && let Some(id) = &gesture.route
            && let Some(before) = target(&self.state.status, id)
            && target(next, id).as_ref() == Some(&before)
        {
            gesture.revision = next["revision"].clone();
        }
    }
}
impl Mutes {
    pub(crate) fn value(&self, id: &str) -> Option<bool> {
        self.0.iter().rev().find(|m| m.id == id).map(|m| m.mute)
    }
    fn submit(&mut self, status: &Value, tx: &mpsc::SyncSender<Request>) -> Result<(), String> {
        let Some(m) = self.0.front() else {
            return Ok(());
        };
        let generation = &status["data"]["snapshot"]["selection_generation"];
        let args = json!({"id":m.id,"set":{"mute":m.mute},"selection_generation":generation,"inventory_generation":status["data"]["inventory_generation"]});
        if tx
            .try_send(("route.set".into(), args, status["revision"].clone()))
            .is_err()
        {
            self.0.clear();
            return Err("操作が混み合っています".into());
        }
        Ok(())
    }
    pub(crate) fn enqueue(
        &mut self,
        status: &Value,
        args: &Value,
        rev: &Value,
        tx: &mpsc::SyncSender<Request>,
    ) -> Result<(), String> {
        let id = strval(&args["id"]);
        let stale = "接続が変更されました。もう一度操作してください。";
        if !rev.is_u64()
            || *rev != status["revision"]
            || args["selection_generation"] != status["data"]["snapshot"]["selection_generation"]
        {
            return Err(stale.into());
        }
        if self.0.len() >= 24 {
            return Err("操作が混み合っています".into());
        }
        let target = target(status, id).ok_or(stale)?;
        // Another mouse-up can be delivered before the next rendered frame.
        let mute = self.value(id).map_or(args["set"]["mute"] == true, |m| !m);
        self.0.push_back(Toggle {
            id: id.to_owned(),
            target,
            mute,
        });
        if self.0.len() == 1 {
            self.submit(status, tx)
        } else {
            Ok(())
        }
    }
    pub(crate) fn finish(
        &mut self,
        reply: Result<u64, String>,
        status: &Value,
        tx: &mpsc::SyncSender<Request>,
    ) -> Result<(), String> {
        let Some(sent) = self.0.pop_front() else {
            return Ok(());
        };
        match reply {
            Err(error) => {
                self.0.clear();
                return Err(error);
            }
            Ok(rev)
                if status["ok"] == true
                    && status["revision"] == rev
                    && std::iter::once(&sent)
                        .chain(&self.0)
                        .all(|m| target(status, &m.id).as_ref() == Some(&m.target)) => {}
            _ => {
                self.0.clear();
                return Err("接続または設定が変わったため、後続の操作を中止しました。".into());
            }
        }
        self.submit(status, tx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn never_rebase_on_foreign_revision_failure_rebinding_or_new_selection() {
        let status = json!({"ok":true,"revision":8,"data":{"inventory_generation":4,
            "snapshot":{"selection_generation":2,"routes":[{"id":"a"},{"id":"b"}]},
            "graph":{"devices":[{"name":"out","device":"id:headphones"}],
                "routes":[{"from":"mic","to":"fx"},{"from":"fx","to":"out"}]}
        }});
        for case in [
            "foreign",
            "failure",
            "rebind",
            "route",
            "selection",
            "inventory",
            "channels",
            "composite",
        ] {
            let (tx, rx) = mpsc::sync_channel(4);
            let mut queue = Mutes::default();
            for id in ["a", "b"] {
                let a = json!({"id":id,"set":{"mute":true},"selection_generation":2});
                queue.enqueue(&status, &a, &json!(8), &tx).unwrap();
            }
            assert_eq!(rx.try_recv().unwrap().1["id"], "a");
            let mut after = status.clone();
            after["revision"] = json!(9);
            match case {
                "foreign" => after["revision"] = json!(10),
                "rebind" => after["data"]["graph"]["devices"][0]["device"] = json!("id:speakers"),
                "route" => after["data"]["snapshot"]["routes"][1]["id"] = json!("c"),
                "selection" => after["data"]["snapshot"]["selection_generation"] = json!(3),
                "inventory" => after["data"]["inventory_generation"] = json!(5),
                "composite" => {
                    after["data"]["graph"]["routes"][1]["composite"] = json!({"id":"fx"})
                }
                "channels" => after["data"]["graph"]["routes"][1]["to_channels"] = json!([1]),
                _ => {}
            }
            let reply = if case == "failure" {
                Err("conflict".into())
            } else {
                Ok(9)
            };
            assert!(queue.finish(reply, &after, &tx).is_err(), "{case}");
            assert!(queue.value("b").is_none());
            assert!(rx.try_recv().is_err());
        }
    }
}
