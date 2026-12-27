//! The provider owns the inputs. Arm reader protection *before* opening a
//! route, including a silent input that may start in the standalone app.
use super::*;

type RoutePair = (usize, (String, String));

use app_capture::Downstream;

// Follow resolved UIDs, never labels. Each input has its own visited set.
fn protection(inv: &Value, pairs: &[RoutePair], muted: &BTreeSet<usize>) -> Result<Downstream> {
    protection_for(inv, pairs, muted, None)
}
fn protection_for(
    inv: &Value,
    pairs: &[RoutePair],
    muted: &BTreeSet<usize>,
    owner: Option<&str>,
) -> Result<Downstream> {
    let mut next = Downstream::new();
    let mut edges = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for (i, (from, to)) in pairs {
        let input = endpoint(inv, &format!("id:{from}"), true)?;
        let output = endpoint(inv, &format!("id:{to}"), false)?;
        let src = input["uid"].as_str().unwrap_or("");
        if app_capture::valid_uid(src)
            && owner.is_none_or(|id| crate::distribution::selection_owner(src) == Some(id))
            && !muted.contains(i)
        {
            next.entry(src.into()).or_default();
        }
        if !muted.contains(i) {
            edges
                .entry(src)
                .or_default()
                .push(output["uid"].as_str().unwrap_or(""));
        }
    }
    let digital = inv["outputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| crate::distribution::possible_loopback(d))
        .filter_map(|d| d["uid"].as_str())
        .collect::<BTreeSet<_>>();
    for (group, targets) in &mut next {
        let mut queue = vec![group.as_str()];
        while let Some(from) = queue.pop() {
            for &to in edges.get(from).into_iter().flatten() {
                ensure!(!to.is_empty(), "unresolved downstream UID");
                if to != group && digital.contains(to) && targets.insert(to.to_owned()) {
                    queue.push(to);
                }
            }
        }
    }
    Ok(next)
}

impl Controller {
    pub(super) fn protect_routes(
        &mut self,
        pairs: &[RoutePair],
        config: &Config,
    ) -> BTreeSet<usize> {
        let indices = pairs
            .iter()
            .filter_map(|(i, (from, _))| {
                let input = endpoint(&self.devices, &format!("id:{from}"), true).ok()?;
                if !input["uid"].as_str().is_some_and(app_capture::valid_uid) {
                    return None;
                }
                if config.routes[*i].mute {
                    // A muted route must not keep its own HAL reader alive.
                    self.reasons[*i] = json!({"code":"muted","message":"ミュート中"});
                    return None;
                }
                Some(*i)
            })
            .collect::<BTreeSet<_>>();
        let muted = pairs
            .iter()
            .filter_map(|(i, _)| config.routes[*i].mute.then_some(*i))
            .collect();
        // Traverse the combined graph first. Partition only the keys, never
        // the downstream edges, so cross-provider return paths stay blocked.
        let downstream = protection(&self.devices, pairs, &muted);
        let mut confirmed = BTreeSet::new();
        for host in self.services.selections() {
            // An unresolved target on a disjoint graph cannot revoke
            // another provider's healthy input. Traverse all edges again
            // with just this provider's starting UIDs on the error path.
            let fallback;
            let all = match &downstream {
                Ok(all) => all,
                Err(_) => {
                    fallback = protection_for(&self.devices, pairs, &muted, Some(host.id()));
                    let Ok(all) = &fallback else {
                        host.target(Downstream::new());
                        continue;
                    };
                    all
                }
            };
            let demands: Downstream = all
                .iter()
                .filter(|(uid, _)| crate::distribution::selection_owner(uid) == Some(host.id()))
                .map(|(uid, targets)| (uid.clone(), targets.clone()))
                .collect();
            if demands.is_empty() {
                host.target(Downstream::new());
                continue;
            }
            if host.prepare(demands).is_ok() {
                confirmed.insert(host.id().to_owned());
            }
        }
        for (i, (from, _)) in pairs {
            if !indices.contains(i) {
                continue;
            }
            let allowed = endpoint(&self.devices, &format!("id:{from}"), true)
                .ok()
                .and_then(|input| {
                    let uid = input["uid"].as_str()?;
                    let host = self
                        .services
                        .get(crate::distribution::selection_owner(uid)?)?;
                    Some(confirmed.contains(host.id()) && host.readable(uid))
                })
                .unwrap_or(false);
            if !allowed {
                self.reasons[*i] = json!({"code":"app_unavailable","message":"入力の接続と返送防止を確認できません"});
            }
        }
        indices
    }
}
// Keep completion and idempotency on the controller. No provider code runs
// here, and a stalled operation cannot hold the graph writer or the panic gate.
pub(super) struct Pending {
    panel: bool,
    provider: String,
    result: mpsc::Receiver<Result<Value>>,
    reply: mpsc::SyncSender<Value>,
    response: Value,
    issued: Instant,
}
impl Pending {
    pub(super) fn new(
        provider: String,
        result: mpsc::Receiver<Result<Value>>,
        reply: mpsc::SyncSender<Value>,
        response: Value,
        panel: bool,
    ) -> Self {
        Self {
            panel,
            provider,
            result,
            reply,
            response,
            issued: Instant::now(),
        }
    }
    pub(super) fn finish(&mut self, c: &mut Controller) -> bool {
        let mut result = match self.result.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) if self.issued.elapsed().as_secs() < 5 => return false,
            Err(_) => Err(anyhow::anyhow!(
                "outcome_unknown: device service did not acknowledge"
            )),
        };
        let service = c
            .services
            .get_mut(&self.provider)
            .expect("issued service job");
        if self.panel {
            service.panel_reads = service.panel_reads.saturating_sub(1);
            if let Ok(v) = &result
                && (v["provider"] != self.provider
                    || v["owner_epoch"] != service.status["owner_epoch"]
                    || v["revision"] != service.status["revision"]
                    || service.declaration.as_deref() != v["declarationHash"].as_str()
                    || !v["uid"].as_str().is_some_and(|uid| service.readable(uid))
                    || self.issued.elapsed().as_secs() >= 2)
            {
                result = Err(anyhow::anyhow!("conflict: stale panel response"));
            }
        } else {
            service.finish(&result);
            if service.pump() && !c.devices.is_null() {
                c.reconcile();
            }
            c.change("provider.operation");
        }
        self.response["revision"] = json!(c.revision);
        match result {
            Ok(v) => self.response["data"] = v,
            Err(e) => {
                let msg = e.to_string();
                let code = msg
                    .split(':')
                    .next()
                    .filter(|s| {
                        matches!(
                            *s,
                            "busy"
                                | "conflict"
                                | "outcome_unknown"
                                | "unavailable"
                                | "invalid_request"
                                | "denied"
                                | "unsupported"
                                | "unverified"
                        )
                    })
                    .unwrap_or("operation_failed");
                self.response["ok"] = json!(false);
                self.response["error"] = json!({"code":code,"message":msg});
            }
        }
        if let Some(k) = self.response["request_id"].as_str()
            && let Some((_, _, response)) = c.requests.iter_mut().find(|(id, ..)| id == k)
        {
            *response = self.response.clone();
        }
        let _ = self.reply.send(self.response.take());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_panels_cannot_overwrite_a_concurrent_edit_or_change_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let id = crate::distribution::SELECTION_ID;
        let host = c.services.get_mut(id).unwrap();
        host.bind("digest").unwrap();
        host.status = json!({"owner_epoch":"e","revision":7,"devices":[{"uid":"A"},{"uid":"B"}]});
        host.panel_reads = 2;
        let make = |uid: &str, view: &str, revision: u64| {
            let (tx, rx) = mpsc::channel();
            let (reply, result) = mpsc::sync_channel(1);
            tx.send(Ok(json!({"provider":id,"owner_epoch":"e","revision":revision,"uid":uid,"declarationHash":"digest","display_id":view,"panel":{"private":uid}}))).unwrap();
            (
                Pending::new(id.into(), rx, reply, json!({"ok":true}), true),
                result,
            )
        };
        let (mut late, a) = make("A", "old", 7);
        let (mut current, b) = make("B", "new", 8);
        host.status["revision"] = json!(8);
        host.pending = true;
        let before = c.revision;
        assert!(current.finish(&mut c) && late.finish(&mut c));
        assert_eq!(b.recv().unwrap()["data"]["panel"]["private"], "B");
        assert_eq!(a.recv().unwrap()["error"]["code"], "conflict");
        let host = c.services.get(id).unwrap();
        assert_eq!(host.panel_reads, 0);
        assert!(host.pending && host.status.get("panel").is_none());
        assert_eq!(c.revision, before);
    }
    #[test]
    fn completion_returns_created_uid_and_caches_only_the_final_result() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let request = json!({"op":"provider.create","args":{"request_id":"unique"}});
        c.requests
            .push_back(("unique".into(), request.clone(), json!({"ok":false})));
        let (send, rx) = mpsc::channel();
        let (reply, result) = mpsc::sync_channel(1);
        let mut job = Pending::new(
            crate::distribution::SELECTION_ID.into(),
            rx,
            reply,
            json!({"ok":true,"request_id":"unique"}),
            false,
        );
        assert!(!job.finish(&mut c));

        send.send(Ok(json!({"uid":"input-A"}))).unwrap();
        assert!(job.finish(&mut c));
        let response = result.recv().unwrap();
        assert_eq!(response["data"]["uid"], "input-A");
        assert_eq!(c.respond(request), response);
    }
    #[test]
    fn protection_tracks_resolved_group_chain_and_preserves_voice() {
        let uid = "dev.amas.appcapture.00000000000000000000000000000001";
        let inv = policy::with_system_devices(&json!({"all":[
            {"id":"app","uid":uid,"maxInputChannels":2},
            {"id":"voice","uid":"Koe_UID","maxInputChannels":2},
            {"id":"mix","uid":"dev.amas.audiorouter.mix","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"bus","uid":"dev.amas.audiorouter.bus","maxInputChannels":2,"maxOutputChannels":2}
        ]}));
        let pairs = vec![
            (0, ("voice".into(), "mix".into())),
            (1, ("mix".into(), "bus".into())),
            (2, ("app".into(), "mix".into())),
        ];
        let next = protection(&inv, &pairs, &BTreeSet::new()).unwrap();
        assert_eq!(
            next[uid],
            BTreeSet::from([
                "dev.amas.audiorouter.mix".into(),
                "dev.amas.audiorouter.bus".into()
            ])
        );
        assert!(
            protection(&inv, &pairs[..2], &BTreeSet::new())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            protection(&inv, &pairs, &BTreeSet::from([1])).unwrap()[uid],
            BTreeSet::from(["dev.amas.audiorouter.mix".into()])
        );
    }

    #[test]
    fn protection_stops_at_hardware_but_follows_unknown_virtual_and_offline_reserved() {
        let group = "dev.amas.appcapture.00000000000000000000000000000001";
        let inv = policy::with_system_devices(&json!({"all":[
            {"id":"app","uid":group,"maxInputChannels":2},
            {"id":"h","uid":"headset","physical":true,"maxInputChannels":2,"maxOutputChannels":2},
            {"id":"v","uid":"org.example.bridge","physical":false,"maxInputChannels":2,"maxOutputChannels":2},
            {"id":"fx","uid":"Koe_UID","maxOutputChannels":1}
        ]}));
        let edge = |i, from: &str, to: &str| (i, (from.to_owned(), to.to_owned()));
        let mut pairs = vec![edge(0, "app", "h"), edge(1, "h", "v"), edge(2, "v", "fx")];
        assert!(protection(&inv, &pairs, &BTreeSet::new()).unwrap()[group].is_empty());
        pairs.push(edge(3, "app", "v"));
        assert_eq!(
            protection(&inv, &pairs, &BTreeSet::new()).unwrap()[group],
            BTreeSet::from(["org.example.bridge".into(), "Koe_UID".into()])
        );
    }

    #[test]
    fn disjoint_groups_only_protect_their_reachable_readers() {
        let first = "dev.amas.appcapture.00000000000000000000000000000001";
        let second = "dev.amas.appcapture.00000000000000000000000000000002";
        let mut inv = policy::with_system_devices(&json!({"all":[
            {"id":"a","uid":first,"maxInputChannels":2},
            {"id":"b","uid":second,"maxInputChannels":2},
            {"id":"x","uid":"X","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"y","uid":"Y","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"z","uid":"Z","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"out","uid":"out","maxOutputChannels":2}
        ]}));
        let pairs = vec![
            (0, ("a".into(), "x".into())),
            (1, ("x".into(), "z".into())),
            (2, ("a".into(), "y".into())),
            (3, ("b".into(), "y".into())),
            (4, ("b".into(), "out".into())),
        ];
        let map = protection(&inv, &pairs, &BTreeSet::new()).unwrap();
        assert_eq!(
            map[first],
            BTreeSet::from(["X".into(), "Y".into(), "Z".into()])
        );
        assert_eq!(map[second], BTreeSet::from(["Y".into()]));
        assert!(protection(&inv, &pairs, &BTreeSet::from([3])).unwrap()[second].is_empty());
        assert!(
            !protection(&inv, &pairs, &BTreeSet::from([3, 4]))
                .unwrap()
                .contains_key(second)
        );
        inv["outputs"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|d| d["id"] == "z")
            .unwrap()["uid"] = Value::Null;
        assert!(protection(&inv, &pairs, &BTreeSet::new()).is_err());
    }

    #[test]
    fn two_services_protect_across_mix_and_independently_withdraw() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let a = "dev.amas.appcapture.port";
        let b = "example.second.arbitrary-uid";
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"a","uid":a,"maxInputChannels":2},
            {"id":"b","uid":b,"maxInputChannels":1,"maxOutputChannels":1},
            {"id":"mix","uid":"mix","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"out","uid":"sink","maxOutputChannels":1}]}));
        let mut config: Config = serde_json::from_value(json!({"routes":[
            {"from":"id:a","to":"id:mix","from_channels":[1],"to_channels":[1]},
            {"from":"id:mix","to":"id:b","from_channels":[1],"to_channels":[1]},
            {"from":"id:b","to":"id:out","from_channels":[1],"to_channels":[1]}
        ]}))
        .unwrap();
        let pairs = vec![
            (0, ("a".into(), "mix".into())),
            (1, ("mix".into(), "b".into())),
            (2, ("b".into(), "out".into())),
        ];
        for uid in [a, b] {
            c.services
                .get_mut(crate::distribution::selection_owner(uid).unwrap())
                .unwrap()
                .status = json!({"devices":[{"uid":uid}]});
        }
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, args| {
            assert_eq!(args["demand"], json!(["dev.amas.appcapture.port"]));
            assert_eq!(args["downstream"].as_object().unwrap().len(), 1);
            assert!(
                args["downstream"]["dev.amas.appcapture.port"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("example.second.arbitrary-uid"))
            );
            Ok(json!({}))
        });
        c.services.get_mut("example.second").unwrap().mock = Some(|_, args| {
            assert_eq!(args["demand"], json!(["example.second.arbitrary-uid"]));
            anyhow::bail!("offline")
        });
        c.reasons = vec![Value::Null; 3];
        c.protect_routes(&pairs, &config);
        assert!(c.reasons[0].is_null());
        assert_eq!(c.reasons[2]["code"], "app_unavailable");
        c.services.get_mut("example.second").unwrap().mock = Some(|_, _| Ok(json!({})));
        c.reasons.fill(Value::Null);
        c.protect_routes(&pairs, &config);
        assert!(c.reasons[2].is_null());
        c.services.get_mut("example.second").unwrap().mock = Some(|_, a| {
            assert_eq!(a["demand"], json!([]));
            Ok(json!({}))
        });
        config.routes[2].mute = true;
        c.protect_routes(&pairs, &config);
        assert_eq!(c.reasons[2]["code"], "muted");
        assert!(c.reasons[0].is_null());
    }

    #[test]
    fn silent_input_opens_only_after_protection_and_preserves_voice() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let uid = "dev.amas.appcapture.00000000000000000000000000000001";
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"app","name":"Music","uid":uid,"maxInputChannels":2},
            {"id":"voice","uid":"Koe_UID","maxInputChannels":2},
            {"id":"mix","uid":"dev.amas.audiorouter.mix","maxInputChannels":2,"maxOutputChannels":2,"isDefaultOutput":true}
        ]}));
        assert!(endpoint(&c.devices, "Music", true).is_err());
        let config: Config = serde_json::from_value(
            json!({"devices":[{"name":"alias","device":"id:app"}],"routes":[
                {"from":"voice","to":"mix","from_channels":[1],"to_channels":[1]},
                {"from":"alias","to":"system:output","from_channels":[1],"to_channels":[1]}
            ]}),
        )
        .unwrap();
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|op, args| {
            assert_eq!(op, "protect");
            assert!(
                args["downstream"]["dev.amas.appcapture.00000000000000000000000000000001"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("dev.amas.audiorouter.mix"))
            );
            Ok(json!({}))
        });
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .status = json!({"devices":[{"uid":uid}]});
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 2);
        assert!(c.reasons[1].is_null());
        let mut muted = config.clone();
        muted.routes[1].mute = true;
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, args| {
            assert_eq!(args["demand"], json!([]));
            Ok(json!({}))
        });
        let routes = c.available_routes(&muted).unwrap().0.routes;
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].from, "voice");
        assert_eq!(c.reasons[1]["code"], "muted");
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, args| {
            assert_eq!(
                args["demand"],
                json!(["dev.amas.appcapture.00000000000000000000000000000001"])
            );
            Ok(json!({}))
        });
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 2);
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, _| anyhow::bail!("offline"));
        let available = c.available_routes(&config).unwrap().0;
        assert_eq!(available.routes.len(), 1);
        assert_eq!(available.routes[0].from, "voice");
        assert_eq!(c.reasons[1]["code"], "app_unavailable");
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .status["devices"][0]["uid"] = json!("replacement");
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, _| Ok(json!({})));
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
    }
}
